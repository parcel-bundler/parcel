package parcel

/*
#define PARCEL_NO_ENTRY_POINT_PROTOTYPES
#include "plugin.h"
*/
import "C"

import (
	"encoding/binary"
	"errors"
	"math"
	"slices"
	"unicode/utf8"
	"unsafe"
)

// A linker runs once the bundle graph is complete, before packaging, and
// generates modules from it. It implements one interface per kind of module it
// generates: either or both of [Linker] and [EntryLinker]. Parcel calls all of
// them in parallel.

// Linker decides what the importer of dependency sees in place of what it
// resolved to. Return the module it sees, or nil to leave the dependency to the
// next linker. The module replaces all of the symbols the dependency requests: see
// [BundleGraph.DependencySymbols].
//
// For application targets, it's called for each dependency that resolves to
// an asset, so return quickly for those the linker doesn't handle.
type Linker interface {
	Link(bundleGraph *BundleGraph, dependency *LinkDependency, options *Options) (*GeneratedModule, error)
}

// ModuleGenerator is a [Resolver] that generates the module for a dependency it
// resolved as [Generated], e.g. one listing assets a framework found in the
// bundle graph. It's called once the bundle graph is complete, in parallel. It's
// an error to return nil. Library targets cannot use [Generated].
type ModuleGenerator interface {
	Resolver
	Generate(bundleGraph *BundleGraph, dependency *GenerateDependency, options *Options) (*GeneratedModule, error)
}

// EntryLinker generates a module that runs when bundle starts, before its
// entries, or returns nil for none. It's called once for each application bundle.
type EntryLinker interface {
	LinkEntry(bundleGraph *BundleGraph, bundle BundleIndex, options *Options) (*GeneratedModule, error)
}

// LinkDependency is a dependency for a [Linker] to link. The symbols it requests,
// and the assets they come from, are [BundleGraph.DependencySymbols].
type LinkDependency struct {
	// Importer is the asset whose dependency it is.
	Importer AssetIndex
	// DependencyIndex is the index of the dependency among the importer's, for
	// [AssetRef.Dependency].
	DependencyIndex int
	// Bundle is the bundle the dependency loads, when it resolved to an asset in
	// another bundle, or [InvalidBundleIndex].
	Bundle BundleIndex
}

// GenerateDependency is a dependency a [ModuleGenerator] resolved as [Generated],
// to generate a module for. It has no target.
type GenerateDependency struct {
	// Importer is the asset whose dependency it is.
	Importer AssetIndex
	// DependencyIndex is the index of the dependency among the importer's, for
	// [AssetRef.Dependency].
	DependencyIndex int
}

// GeneratedModule is a module a linker or resolver generated from the bundle graph.
type GeneratedModule struct {
	// Code is the module's code. It runs before Exports are evaluated, e.g. to
	// define something they share, or may assign its own exports. May be nil.
	Code *GeneratedCode
	// Exports has an expression for each of the module's exports. An export named
	// "*" is the whole exports object. These should include every symbol the
	// dependency requests: use [GeneratedCode.WriteImportSymbol] alone to pass one
	// through. For import(), the importer gets a promise for them.
	//
	// An expression that imports a symbol is evaluated when the export is first
	// read.
	Exports map[string]*GeneratedCode
	// ID is the module's ID in the output, which must be unique and stable
	// between builds. "" for one Parcel derives from the plugin and what the
	// module was generated for.
	ID string
}

// GeneratedCode is the code of a generated module, in CommonJS form. It
// refers to assets and bundles whose final IDs and names Parcel only knows when
// it packages the module, so it's built from parts, which Parcel fills in: text,
// which is code, and references. The zero value is empty and ready to use, but
// must not be copied once written to.
//
// It's an io.Writer, so fmt.Fprintf appends formatted text:
//
//	var code parcel.GeneratedCode
//	fmt.Fprintf(&code, "exports[%q] = ", name)
//	code.WriteAssetID(asset)
//	code.WriteString(";\n")
//	return &parcel.GeneratedModule{Code: &code}, nil
type GeneratedCode struct {
	// encoded is the parts so far, encoded for the ABI: see GeneratedModule.code in
	// plugin.h.
	encoded []byte
	// text is text not encoded yet, so consecutive text becomes one part.
	text []byte
}

// The kinds of part in a C.GeneratedModule's code.
const (
	codePartText         = C.PARCEL_CODE_TEXT
	codePartRequire      = C.PARCEL_CODE_REQUIRE
	codePartAssetID      = C.PARCEL_CODE_ASSET_ID
	codePartBundleName   = C.PARCEL_CODE_BUNDLE_NAME
	codePartBundleURL    = C.PARCEL_CODE_BUNDLE_URL
	codePartImportMap    = C.PARCEL_CODE_IMPORT_MAP
	codePartQuoteStart   = C.PARCEL_CODE_QUOTE_START
	codePartQuoteEnd     = C.PARCEL_CODE_QUOTE_END
	codePartImportSymbol = C.PARCEL_CODE_IMPORT_SYMBOL
)

// Write appends text, implementing io.Writer. It never fails. Parcel rejects
// text that isn't valid UTF-8.
func (c *GeneratedCode) Write(text []byte) (int, error) {
	c.text = append(c.text, text...)
	return len(text), nil
}

// WriteString appends text. It never fails. Parcel rejects text that isn't valid
// UTF-8.
func (c *GeneratedCode) WriteString(text string) (int, error) {
	c.text = append(c.text, text...)
	return len(text), nil
}

// WriteImportSymbol appends an expression for the asset's export name, e.g. a
// symbol from [BundleGraph.DependencySymbols], or its whole exports object for
// "*". Like an import, it evaluates the asset before the generated module, however
// many symbols are imported from it, and loads the asset's bundle first.
func (c *GeneratedCode) WriteImportSymbol(asset AssetIndex, name string) {
	c.part(codePartImportSymbol)
	c.encoded = binary.LittleEndian.AppendUint32(c.encoded, uint32(asset))
	c.encoded = appendSized(c.encoded, name)
}

// WriteRequire appends an expression that evaluates the asset where it's written,
// for its exports object, e.g. for a registry that loads modules when they're
// needed. Use [GeneratedCode.WriteImportSymbol] to use an export. The object only
// has exports that something else in the graph uses.
//
// Parcel makes sure the asset's bundle is loaded before the module runs. An asset
// that uses top-level await is evaluated first too, but only a module that replaces
// a static import can require one.
func (c *GeneratedCode) WriteRequire(asset AssetIndex) {
	c.part(codePartRequire)
	c.encoded = binary.LittleEndian.AppendUint32(c.encoded, uint32(asset))
}

// WriteAssetID appends a string literal of the asset's ID, which it keeps in the
// output, e.g. to load it by ID later.
func (c *GeneratedCode) WriteAssetID(asset AssetIndex) {
	c.part(codePartAssetID)
	c.encoded = binary.LittleEndian.AppendUint32(c.encoded, uint32(asset))
}

// WriteBundleName appends a string literal of the bundle's final name, relative
// to its target's dist directory.
//
// The bundle can't be one the module itself is in when Parcel hashes the
// bundle's contents into its name, such as the bundle passed to an
// [EntryLinker]: its name isn't known until its contents are.
func (c *GeneratedCode) WriteBundleName(bundle BundleIndex) {
	c.part(codePartBundleName)
	c.encoded = binary.LittleEndian.AppendUint64(c.encoded, uint64(bundle))
}

// WriteBundleURL appends a string literal of the bundle's final URL. As with
// WriteBundleName, it can't be a content hashed one the module itself is in.
func (c *GeneratedCode) WriteBundleURL(bundle BundleIndex) {
	c.part(codePartBundleURL)
	c.encoded = binary.LittleEndian.AppendUint64(c.encoded, uint64(bundle))
}

// WriteImportMap appends an object literal mapping the stable keys of the bundles
// whose final names differ from them (i.e. content hashed ones) to their final
// names.
func (c *GeneratedCode) WriteImportMap(bundles ...BundleIndex) {
	c.part(codePartImportMap)
	c.encoded = binary.LittleEndian.AppendUint32(c.encoded, uint32(len(bundles)))
	for _, bundle := range bundles {
		c.encoded = binary.LittleEndian.AppendUint64(c.encoded, uint64(bundle))
	}
}

// WriteQuoted appends a string literal of code, once the IDs and names it refers
// to are filled in.
func (c *GeneratedCode) WriteQuoted(code *GeneratedCode) {
	// Encoded first, in case it's c itself.
	quoted := code.bytes()
	c.part(codePartQuoteStart)
	c.encoded = append(c.encoded, quoted...)
	c.part(codePartQuoteEnd)
}

// WriteCode appends code.
func (c *GeneratedCode) WriteCode(code *GeneratedCode) {
	encoded, text := code.encoded, code.text
	if len(encoded) > 0 {
		c.flushText()
		c.encoded = append(c.encoded, encoded...)
	}
	c.text = append(c.text, text...)
}

// part starts a part of kind, after any text before it.
func (c *GeneratedCode) part(kind byte) {
	c.flushText()
	c.encoded = append(c.encoded, kind)
}

func (c *GeneratedCode) flushText() {
	c.encoded = appendText(c.encoded, c.text)
	// Not c.text[:0]: WriteCode may be reading what it held.
	c.text = nil
}

// bytes returns the code encoded for the ABI, leaving c as it was.
func (c *GeneratedCode) bytes() []byte {
	if c == nil {
		return nil
	}
	return appendText(c.encoded[:len(c.encoded):len(c.encoded)], c.text)
}

// appendSized appends data after its byte length.
func appendSized[T string | []byte](encoded []byte, data T) []byte {
	encoded = binary.LittleEndian.AppendUint32(encoded, uint32(len(data)))
	return append(encoded, data...)
}

// encodeExports returns a module's exports encoded for the ABI, in order of their
// names, so the module is the same in every build.
func encodeExports(exports map[string]*GeneratedCode) []byte {
	names := make([]string, 0, len(exports))
	for name := range exports {
		names = append(names, name)
	}
	slices.Sort(names)
	var encoded []byte
	for _, name := range names {
		encoded = appendSized(encoded, name)
		encoded = appendSized(encoded, exports[name].bytes())
	}
	return encoded
}

// appendText appends text to encoded as parts. A part's length is 32 bits, so
// longer text is split, between characters.
func appendText(encoded, text []byte) []byte {
	for len(text) > 0 {
		length := len(text)
		if uint64(length) > math.MaxUint32 {
			length = splitText(text, math.MaxUint32)
		}
		encoded = append(encoded, codePartText)
		encoded = binary.LittleEndian.AppendUint32(encoded, uint32(length))
		encoded = append(encoded, text[:length]...)
		text = text[length:]
	}
	return encoded
}

// splitText returns the length of the longest prefix of text, which is longer
// than limit, that is at most limit bytes and ends between characters. Text that
// isn't UTF-8 is split anywhere, for Parcel to reject.
func splitText(text []byte, limit uint32) int {
	for length := int(limit); length > int(limit)-utf8.UTFMax && length > 0; length-- {
		if utf8.RuneStart(text[length]) {
			return length
		}
	}
	return int(limit)
}

// isLinker reports whether plugin links any kind of module.
func isLinker(plugin any) bool {
	switch plugin.(type) {
	case Linker, EntryLinker:
		return true
	}
	return false
}

// linkerAs returns the linker behind state as a T, one of a linker's interfaces,
// and false when it does not implement it, or anything went wrong, which is
// written to diag. Parcel calls every linker for each kind of module, so one
// that doesn't generate a kind is not an error, unless it is no linker at all.
func linkerAs[T any](state unsafe.Pointer, diag *C.DiagnosticOptions) (T, bool) {
	plugin, err := pluginAs[any](state, "")
	if err == nil && !isLinker(plugin) {
		err = errors.New("plugin implements neither Link nor LinkEntry, so it cannot be used as a linker")
	}
	if err != nil {
		writeDiagnostic(diag, err)
	}
	linker, ok := plugin.(T)
	return linker, ok && err == nil
}

//export parcel_plugin_link
func parcel_plugin_link(rawGraph C.BundleGraph, dependency *C.LinkDependency, rawOptions C.Options, result *C.GeneratedModule, state unsafe.Pointer, diag *C.DiagnosticOptions) {
	defer recoverDiagnostic("link", diag)
	linker, ok := linkerAs[Linker](state, diag)
	// Every field read below is in the first layout, which ends at bundle.
	if !ok || dependency == nil || uintptr(dependency.size) < unsafe.Offsetof(dependency.bundle)+unsafe.Sizeof(dependency.bundle) {
		return
	}
	module, err := linker.Link(
		&BundleGraph{ptr: rawGraph, options: rawOptions},
		&LinkDependency{
			Importer:        AssetIndex(dependency.importer),
			DependencyIndex: int(dependency.dependency_index),
			Bundle:          BundleIndex(dependency.bundle),
		},
		&Options{ptr: rawOptions},
	)
	writeModule(result, module, err, diag)
}

//export parcel_plugin_generate
func parcel_plugin_generate(rawGraph C.BundleGraph, dependency *C.GenerateDependency, rawOptions C.Options, result *C.GeneratedModule, state unsafe.Pointer, diag *C.DiagnosticOptions) {
	defer recoverDiagnostic("generate", diag)
	generator, err := pluginAs[ModuleGenerator](state, "Generate")
	if err != nil {
		writeDiagnostic(diag, err)
		return
	}
	// Every field read below is in the first layout, which ends at dependency_index.
	if dependency == nil || uintptr(dependency.size) < unsafe.Offsetof(dependency.dependency_index)+unsafe.Sizeof(dependency.dependency_index) {
		return
	}
	module, err := generator.Generate(
		&BundleGraph{ptr: rawGraph, options: rawOptions},
		&GenerateDependency{
			Importer:        AssetIndex(dependency.importer),
			DependencyIndex: int(dependency.dependency_index),
		},
		&Options{ptr: rawOptions},
	)
	writeModule(result, module, err, diag)
}

//export parcel_plugin_link_entry
func parcel_plugin_link_entry(rawGraph C.BundleGraph, bundle C.BundleIndex, rawOptions C.Options, result *C.GeneratedModule, state unsafe.Pointer, diag *C.DiagnosticOptions) {
	defer recoverDiagnostic("link_entry", diag)
	linker, ok := linkerAs[EntryLinker](state, diag)
	if !ok {
		return
	}
	module, err := linker.LinkEntry(
		&BundleGraph{ptr: rawGraph, options: rawOptions},
		BundleIndex(bundle),
		&Options{ptr: rawOptions},
	)
	writeModule(result, module, err, diag)
}

// writeModule writes what a plugin returned into the result Parcel allocated, or
// its error into diag. Every field is in the result's first layout; one added
// later must check raw.size. A nil module leaves it alone, which generates nothing.
func writeModule(raw *C.GeneratedModule, module *GeneratedModule, err error, diag *C.DiagnosticOptions) {
	if err != nil {
		writeDiagnostic(diag, err)
		return
	}
	if raw == nil || module == nil {
		return
	}
	if code := module.Code.bytes(); len(code) > 0 {
		C.parcel_buffer_write(&raw.code, (*C.uint8_t)(unsafe.Pointer(&code[0])), C.uintptr_t(len(code)))
	}
	if exports := encodeExports(module.Exports); len(exports) > 0 {
		C.parcel_buffer_write(&raw.exports, (*C.uint8_t)(unsafe.Pointer(&exports[0])), C.uintptr_t(len(exports)))
	}
	writeName(&raw.id, module.ID)
	raw.generated = true
}
