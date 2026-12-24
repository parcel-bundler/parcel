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
	"unicode/utf8"
	"unsafe"
)

// A linker runs once the bundle graph is complete, before packaging, and
// generates modules from it. It implements one interface per kind of module it
// generates: any of [Linker], [ModuleGenerator] and [EntryLinker]. Parcel calls
// all of them in parallel.

// Linker decides what the importer of dependency sees in place of the asset it
// resolved to. Return the module it sees, or nil to leave the dependency to the
// next linker.
//
// It's called for every dependency of every bundled asset that resolves to an
// asset, so return quickly for those the linker doesn't handle.
type Linker interface {
	Link(bundleGraph *BundleGraph, dependency *LinkDependency, options *Options) (*LinkResult, error)
}

// ModuleGenerator generates the module for a dependency a resolver resolved as
// [Linked], e.g. one listing assets a framework found in the bundle graph.
// Return nil to leave the dependency to the next linker. It's an error if none
// generates it.
type ModuleGenerator interface {
	Generate(bundleGraph *BundleGraph, dependency *GenerateDependency, options *Options) (*LinkResult, error)
}

// EntryLinker generates a module that runs when bundle starts, before its
// entries, or returns nil for none. It's called once for each bundle.
type EntryLinker interface {
	LinkEntry(bundleGraph *BundleGraph, bundle BundleIndex, options *Options) (*LinkResult, error)
}

// LinkDependency is a dependency for a [Linker] to link, and what it resolved to.
type LinkDependency struct {
	// Importer is the asset whose dependency it is.
	Importer AssetIndex
	// DependencyIndex is the index of the dependency among the importer's, for
	// [AssetRef.Dependency].
	DependencyIndex int
	// Target is the asset the dependency resolved to.
	Target AssetIndex
	// Bundle is the bundle the dependency loads, when it resolved to an asset in
	// another bundle, or [InvalidBundleIndex].
	Bundle BundleIndex
}

// GenerateDependency is a dependency a resolver resolved as [Linked], for a
// [ModuleGenerator] to generate a module for. It has no target.
type GenerateDependency struct {
	// Importer is the asset whose dependency it is.
	Importer AssetIndex
	// DependencyIndex is the index of the dependency among the importer's, for
	// [AssetRef.Dependency].
	DependencyIndex int
}

// LinkResult is a module a linker generated.
type LinkResult struct {
	Code *LinkedCode
	// ID is the module's ID in the output, which must be unique and stable
	// between builds. "" for one Parcel derives from the linker and what the
	// module was generated for.
	ID string
}

// LinkedCode is the code of a module a linker generates, in CommonJS form. It
// refers to assets and bundles whose final IDs and names Parcel only knows when
// it packages the module, so it's built from parts, which Parcel fills in: text,
// which is code, and references. The zero value is empty and ready to use, but
// must not be copied once written to.
//
// It's an io.Writer, so fmt.Fprintf appends formatted text:
//
//	var code parcel.LinkedCode
//	fmt.Fprintf(&code, "exports[%q] = ", name)
//	code.WriteAssetID(dependency.Target)
//	code.WriteString(";\n")
//	return &parcel.LinkResult{Code: &code}, nil
type LinkedCode struct {
	// encoded is the parts so far, encoded for the ABI: see LinkResult.code in
	// plugin.h.
	encoded []byte
	// text is text not encoded yet, so consecutive text becomes one part.
	text []byte
}

// The kinds of part in a C.LinkResult's code.
const (
	linkCodeText       = C.PARCEL_LINK_CODE_TEXT
	linkCodeRequire    = C.PARCEL_LINK_CODE_REQUIRE
	linkCodeAssetID    = C.PARCEL_LINK_CODE_ASSET_ID
	linkCodeBundleName = C.PARCEL_LINK_CODE_BUNDLE_NAME
	linkCodeBundleURL  = C.PARCEL_LINK_CODE_BUNDLE_URL
	linkCodeImportMap  = C.PARCEL_LINK_CODE_IMPORT_MAP
	linkCodeQuoteStart = C.PARCEL_LINK_CODE_QUOTE_START
	linkCodeQuoteEnd   = C.PARCEL_LINK_CODE_QUOTE_END
)

// Write appends text, implementing io.Writer. It never fails. Parcel rejects
// text that isn't valid UTF-8.
func (c *LinkedCode) Write(text []byte) (int, error) {
	c.text = append(c.text, text...)
	return len(text), nil
}

// WriteString appends text. It never fails. Parcel rejects text that isn't valid
// UTF-8.
func (c *LinkedCode) WriteString(text string) (int, error) {
	c.text = append(c.text, text...)
	return len(text), nil
}

// WriteRequire appends an expression for the asset's exports. Parcel makes sure
// the asset is loaded, and evaluated if it uses top-level await, before the
// module runs.
func (c *LinkedCode) WriteRequire(asset AssetIndex) {
	c.part(linkCodeRequire)
	c.encoded = binary.LittleEndian.AppendUint32(c.encoded, uint32(asset))
}

// WriteAssetID appends a string literal of the asset's ID, which it keeps in the
// output, e.g. to load it by ID later.
func (c *LinkedCode) WriteAssetID(asset AssetIndex) {
	c.part(linkCodeAssetID)
	c.encoded = binary.LittleEndian.AppendUint32(c.encoded, uint32(asset))
}

// WriteBundleName appends a string literal of the bundle's final name, relative
// to its target's dist directory.
//
// The bundle can't be one the module itself is in when Parcel hashes the
// bundle's contents into its name, such as the bundle passed to an
// [EntryLinker]: its name isn't known until its contents are.
func (c *LinkedCode) WriteBundleName(bundle BundleIndex) {
	c.part(linkCodeBundleName)
	c.encoded = binary.LittleEndian.AppendUint64(c.encoded, uint64(bundle))
}

// WriteBundleURL appends a string literal of the bundle's final URL. As with
// WriteBundleName, it can't be a content hashed one the module itself is in.
func (c *LinkedCode) WriteBundleURL(bundle BundleIndex) {
	c.part(linkCodeBundleURL)
	c.encoded = binary.LittleEndian.AppendUint64(c.encoded, uint64(bundle))
}

// WriteImportMap appends an object literal mapping the stable keys of the bundles
// whose final names differ from them (i.e. content hashed ones) to their final
// names.
func (c *LinkedCode) WriteImportMap(bundles ...BundleIndex) {
	c.part(linkCodeImportMap)
	c.encoded = binary.LittleEndian.AppendUint32(c.encoded, uint32(len(bundles)))
	for _, bundle := range bundles {
		c.encoded = binary.LittleEndian.AppendUint64(c.encoded, uint64(bundle))
	}
}

// WriteQuoted appends a string literal of code, once the IDs and names it refers
// to are filled in.
func (c *LinkedCode) WriteQuoted(code *LinkedCode) {
	// Encoded first, in case it's c itself.
	quoted := code.bytes()
	c.part(linkCodeQuoteStart)
	c.encoded = append(c.encoded, quoted...)
	c.part(linkCodeQuoteEnd)
}

// WriteCode appends code.
func (c *LinkedCode) WriteCode(code *LinkedCode) {
	encoded, text := code.encoded, code.text
	if len(encoded) > 0 {
		c.flushText()
		c.encoded = append(c.encoded, encoded...)
	}
	c.text = append(c.text, text...)
}

// part starts a part of kind, after any text before it.
func (c *LinkedCode) part(kind byte) {
	c.flushText()
	c.encoded = append(c.encoded, kind)
}

func (c *LinkedCode) flushText() {
	c.encoded = appendText(c.encoded, c.text)
	// Not c.text[:0]: WriteCode may be reading what it held.
	c.text = nil
}

// bytes returns the code encoded for the ABI, leaving c as it was.
func (c *LinkedCode) bytes() []byte {
	if c == nil {
		return nil
	}
	return appendText(c.encoded[:len(c.encoded):len(c.encoded)], c.text)
}

// appendText appends text to encoded as parts. A part's length is 32 bits, so
// longer text is split, between characters.
func appendText(encoded, text []byte) []byte {
	for len(text) > 0 {
		length := len(text)
		if uint64(length) > math.MaxUint32 {
			length = splitText(text, math.MaxUint32)
		}
		encoded = append(encoded, linkCodeText)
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

// isLinker reports whether plugin generates any kind of module.
func isLinker(plugin any) bool {
	switch plugin.(type) {
	case Linker, ModuleGenerator, EntryLinker:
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
		err = errors.New("plugin implements none of Link, Generate and LinkEntry, so it cannot be used as a linker")
	}
	if err != nil {
		writeDiagnostic(diag, err)
	}
	linker, ok := plugin.(T)
	return linker, ok && err == nil
}

//export parcel_plugin_link
func parcel_plugin_link(rawGraph C.BundleGraph, dependency *C.LinkDependency, rawOptions C.Options, result *C.LinkResult, state unsafe.Pointer, diag *C.DiagnosticOptions) {
	defer recoverDiagnostic("link", diag)
	linker, ok := linkerAs[Linker](state, diag)
	// Every field read below is in the first layout, which ends at bundle.
	if !ok || dependency == nil || uintptr(dependency.size) < unsafe.Offsetof(dependency.bundle)+unsafe.Sizeof(dependency.bundle) {
		return
	}
	linked, err := linker.Link(
		&BundleGraph{ptr: rawGraph, options: rawOptions},
		&LinkDependency{
			Importer:        AssetIndex(dependency.importer),
			DependencyIndex: int(dependency.dependency_index),
			Target:          AssetIndex(dependency.target),
			Bundle:          BundleIndex(dependency.bundle),
		},
		&Options{ptr: rawOptions},
	)
	writeLinked(result, linked, err, diag)
}

//export parcel_plugin_generate
func parcel_plugin_generate(rawGraph C.BundleGraph, dependency *C.GenerateDependency, rawOptions C.Options, result *C.LinkResult, state unsafe.Pointer, diag *C.DiagnosticOptions) {
	defer recoverDiagnostic("generate", diag)
	generator, ok := linkerAs[ModuleGenerator](state, diag)
	// Every field read below is in the first layout, which ends at dependency_index.
	if !ok || dependency == nil || uintptr(dependency.size) < unsafe.Offsetof(dependency.dependency_index)+unsafe.Sizeof(dependency.dependency_index) {
		return
	}
	linked, err := generator.Generate(
		&BundleGraph{ptr: rawGraph, options: rawOptions},
		&GenerateDependency{
			Importer:        AssetIndex(dependency.importer),
			DependencyIndex: int(dependency.dependency_index),
		},
		&Options{ptr: rawOptions},
	)
	writeLinked(result, linked, err, diag)
}

//export parcel_plugin_link_entry
func parcel_plugin_link_entry(rawGraph C.BundleGraph, bundle C.BundleIndex, rawOptions C.Options, result *C.LinkResult, state unsafe.Pointer, diag *C.DiagnosticOptions) {
	defer recoverDiagnostic("link_entry", diag)
	linker, ok := linkerAs[EntryLinker](state, diag)
	if !ok {
		return
	}
	linked, err := linker.LinkEntry(
		&BundleGraph{ptr: rawGraph, options: rawOptions},
		BundleIndex(bundle),
		&Options{ptr: rawOptions},
	)
	writeLinked(result, linked, err, diag)
}

// writeLinked writes what a linker returned into the result Parcel allocated, or
// its error into diag. Every field is in the result's first layout; one added
// later must check raw.size. A nil linked leaves it alone, which links nothing.
func writeLinked(raw *C.LinkResult, linked *LinkResult, err error, diag *C.DiagnosticOptions) {
	if err != nil {
		writeDiagnostic(diag, err)
		return
	}
	if raw == nil || linked == nil {
		return
	}
	if code := linked.Code.bytes(); len(code) > 0 {
		C.parcel_buffer_write(&raw.code, (*C.uint8_t)(unsafe.Pointer(&code[0])), C.uintptr_t(len(code)))
	}
	writeName(&raw.id, linked.ID)
	raw.linked = true
}
