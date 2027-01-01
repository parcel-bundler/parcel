package parcel

/*
#define PARCEL_NO_ENTRY_POINT_PROTOTYPES
#include "plugin.h"
*/
import "C"

import (
	"errors"
	"fmt"
	"runtime"
	"unicode/utf8"
	"unsafe"
)

// EntryResolver resolves the entries the build was given, e.g. the project
// directory to a framework's server and browser entries, generating either when
// the project doesn't have its own.
//
// path is the absolute path of a file or directory. Return nil to leave it to
// the next entry resolver; an empty slice that is not nil resolves it to no
// entries. Files read through options are tracked: a change to one resolves the
// entries again.
//
// An entry resolver may also implement [OutputGenerator].
type EntryResolver interface {
	ResolveEntry(path string, options *Options) ([]EntryOptions, error)
}

// OutputGenerator is implemented by an [EntryResolver] that generates files from
// the finished build, e.g. a deployment platform's configuration naming the
// server's modules and the browser's assets. entries are all those its
// ResolveEntry returned, in order, for each path the build was given in turn.
//
// It's called once per build, after every bundle is written, so bundle names are
// final. Parcel writes the files, skipping those whose contents didn't change,
// and deletes those a later build no longer generates. Files read through
// options are tracked: a change to one generates the files again.
type OutputGenerator interface {
	GenerateOutputs(entries []BuiltEntry, bundleGraph *BundleGraph, options *Options) ([]OutputFile, error)
}

// BuiltEntry is an entry an [EntryResolver] resolved, once it's built.
type BuiltEntry struct {
	// Path is the path the build was given, which ResolveEntry resolved to the
	// entry.
	Path string
	// Bundle is the entry's bundle, for [BundleGraph.Bundle].
	Bundle BundleIndex
}

// OutputFile is a file an [OutputGenerator] generates from the finished build.
type OutputFile struct {
	// Path is the absolute path to write the file to.
	Path     string
	Contents Content
}

// EntryOptions is an entry an [EntryResolver] returns.
//
//	parcel.EntryOptions{
//		FilePath: filepath.Join(path, "src/server.tsx"),
//		Target:   parcel.TargetOptions{Environment: parcel.EnvironmentNode},
//	}
type EntryOptions struct {
	// FilePath is the absolute path of the entry's file. Required.
	FilePath string
	// Target is the entry's target. Its zero value is a browser target with every
	// default.
	Target TargetOptions
	// Code is the entry's contents, for an entry the plugin generates, e.g. a
	// framework's default when the project doesn't have its own. FilePath then
	// only names it: its type comes from the extension, and imports in it resolve
	// from its directory, but the file need not exist. nil reads the file. Set it
	// with [Ptr].
	Code *string
	// DistEntry is the absolute path to write the entry's bundle to, in place of
	// a name a namer chooses, or "".
	DistEntry string
}

// TargetOptions is the target of an entry an [EntryResolver] returns. Whatever
// it leaves unset is filled in as for any entry: the output format from the
// entry's extension and its package.json type, the engines from the
// package.json, and the dist dir, public URL and optimization from the build's
// options (see [Options.DistDir] and so on).
//
// Fields whose zero value is a setting of its own are pointers, nil when unset.
// Set them with [Ptr]:
//
//	parcel.TargetOptions{
//		Environment:        parcel.EnvironmentNode,
//		OutputFormat:       parcel.Ptr(parcel.OutputFormatCommonJS),
//		IncludeNodeModules: parcel.Ptr(true),
//	}
type TargetOptions struct {
	Environment  Environment
	OutputFormat *OutputFormat
	SourceType   *SourceType
	// Engines holds the minimum engine versions. A pointer to the zero Engines
	// is for none.
	Engines *Engines
	// DistDir is the absolute path of the output directory.
	DistDir string
	// PublicURL is the URL the output is served from, which may be empty.
	PublicURL *string
	// IncludeNodeModules is whether to bundle packages from node_modules, rather
	// than leave them to be imported at runtime.
	IncludeNodeModules *bool
	ShouldOptimize     *bool
	// Defines replaces global names and member paths, such as __DEV__,
	// process.env.API_URL or import.meta.env.API_URL, in the target's code with
	// JavaScript expressions, given as source code:
	// {"__DEV__": "false", "VERSION": `"1.2.3"`}. Code for other environments
	// derived from this target has them too, unless their own targets set theirs,
	// which may be empty but not nil for none.
	Defines map[string]string
	// Conditions and CustomConditions, for those without an ExportsConditions
	// flag, resolve packages' exports with these conditions too, besides the
	// environment's. Code for other environments of the same kind (server or
	// browser) derived from this target has them too, unless their own targets
	// set either. An empty CustomConditions that is not nil sets none.
	Conditions       ExportsConditions
	CustomConditions []string
	IsLibrary        bool
	// IsIsomorphic is whether servers run the target's code too, e.g. components
	// a server renders to HTML. Server code can then import it with env:
	// 'browser' and run it. Only for [EnvironmentBrowser].
	IsIsomorphic bool
	// Environments configures the targets of code the entry's code switches to
	// another environment, each named by its Environment, e.g. the browser target
	// of a server entry's client components. What they leave unset is that of the
	// target derived from this one, not filled in as for an entry. They can't be
	// libraries or have Environments of their own, nor configure this target's
	// environment, or another one twice.
	Environments []TargetOptions
}

// Ptr returns a pointer to value, for setting optional fields such as those of
// [TargetOptions].
func Ptr[T any](value T) *T { return &value }

//export parcel_plugin_resolve_entry
func parcel_plugin_resolve_entry(path *C.uint8_t, pathLen C.uintptr_t, rawOptions C.Options, rawEntries C.Entries, state unsafe.Pointer, diag *C.DiagnosticOptions) (resolved C.bool) {
	defer recoverDiagnostic("resolve_entry", diag)
	plugin, err := pluginAs[EntryResolver](state, "ResolveEntry")
	if err != nil {
		writeDiagnostic(diag, err)
		return false
	}
	entries, err := plugin.ResolveEntry(goString(unsafe.Pointer(path), uintptr(pathLen)), &Options{ptr: rawOptions})
	if err != nil {
		writeDiagnostic(diag, err)
		return false
	}
	for i := range entries {
		// Failing discards the entries already added.
		if err := entries[i].add(rawEntries); err != nil {
			writeDiagnostic(diag, err)
			return false
		}
	}
	return entries != nil
}

//export parcel_plugin_generate_outputs
func parcel_plugin_generate_outputs(rawEntries *C.BuiltEntry, entriesLen C.uintptr_t, rawGraph C.BundleGraph, rawOptions C.Options, rawOutputs C.Outputs, state unsafe.Pointer, diag *C.DiagnosticOptions) {
	defer recoverDiagnostic("generate_outputs", diag)
	// Parcel calls this for every entry resolver, whether it generates files or not.
	plugin, err := pluginAs[EntryResolver](state, "ResolveEntry")
	if err != nil {
		writeDiagnostic(diag, err)
		return
	}
	generator, ok := plugin.(OutputGenerator)
	if !ok {
		return
	}
	entries := make([]BuiltEntry, 0, int(entriesLen))
	for _, entry := range unsafe.Slice(rawEntries, int(entriesLen)) {
		entries = append(entries, BuiltEntry{
			Path:   goString(unsafe.Pointer(entry.path), uintptr(entry.path_len)),
			Bundle: BundleIndex(entry.bundle),
		})
	}
	outputs, err := generator.GenerateOutputs(
		entries,
		&BundleGraph{ptr: rawGraph, options: rawOptions},
		&Options{ptr: rawOptions},
	)
	if err != nil {
		writeDiagnostic(diag, err)
		return
	}
	for i := range outputs {
		if err := outputs[i].add(rawOutputs); err != nil {
			writeDiagnostic(diag, err)
			return
		}
	}
}

func (f *OutputFile) add(outputs C.Outputs) error {
	contents, err := contentString(f.Contents)
	if err != nil {
		return fmt.Errorf("could not write the generated file %s: %w", f.Path, err)
	}
	if !C.parcel_outputs_add(outputs, stringPtr(f.Path), C.uintptr_t(len(f.Path)), stringPtr(contents), C.uintptr_t(len(contents))) {
		return fmt.Errorf("Parcel could not write the generated file %s: its path must be absolute", f.Path)
	}
	return nil
}

func (e *EntryOptions) add(entries C.Entries) error {
	// Parcel copies what it keeps before returning, so everything is passed by
	// reference to Go memory. All of it that a struct points to is pinned, since
	// cgo forbids passing C a struct that holds an unpinned pointer into the Go
	// heap.
	var pinner runtime.Pinner
	defer pinner.Unpin()

	// Zeroed, padding included, with the size this SDK was built with: an older
	// Parcel rejects anything it finds in fields it does not know.
	var raw C.EntryOptions
	raw.size = C.sizeof_EntryOptions
	raw.file_path, raw.file_path_len = borrowString(&pinner, e.FilePath)
	raw.dist_entry, raw.dist_entry_len = borrowString(&pinner, e.DistEntry)
	if e.Code != nil {
		raw.code, raw.code_len = borrowSetString(&pinner, *e.Code)
	}

	var target C.TargetOptions
	e.Target.writeRaw(&target, &pinner)
	if len(e.Target.Environments) > 0 {
		environments := make([]C.TargetOptions, len(e.Target.Environments))
		for i := range e.Target.Environments {
			environment := &e.Target.Environments[i]
			if len(environment.Environments) > 0 {
				return errors.New("a target configured for another environment can't configure environments of its own")
			}
			environment.writeRaw(&environments[i], &pinner)
		}
		pinner.Pin(&environments[0])
		target.environments = &environments[0]
		target.environments_len = C.uintptr_t(len(environments))
	}
	pinner.Pin(&target)
	raw.target = &target

	if !C.parcel_entries_add(entries, &raw) {
		return fmt.Errorf("Parcel could not add the entry %s: its paths must be absolute, and its target only use options this version of Parcel supports", e.FilePath)
	}
	return nil
}

// writeRaw fills raw, which must be zeroed, with all of t but its Environments,
// pinning what it points to.
func (t *TargetOptions) writeRaw(raw *C.TargetOptions, pinner *runtime.Pinner) {
	raw.size = C.sizeof_TargetOptions
	raw.environment = C.EnvironmentFFI(t.Environment)
	raw.is_library = C.bool(t.IsLibrary)
	raw.is_isomorphic = C.bool(t.IsIsomorphic)
	if t.OutputFormat != nil {
		raw.flags |= C.PARCEL_TARGET_HAS_OUTPUT_FORMAT
		raw.output_format = C.OutputFormat(*t.OutputFormat)
	}
	if t.SourceType != nil {
		raw.flags |= C.PARCEL_TARGET_HAS_SOURCE_TYPE
		raw.source_type = C.SourceType(*t.SourceType)
	}
	if t.ShouldOptimize != nil {
		raw.flags |= C.PARCEL_TARGET_HAS_SHOULD_OPTIMIZE
		raw.should_optimize = C.bool(*t.ShouldOptimize)
	}
	if t.IncludeNodeModules != nil {
		raw.flags |= C.PARCEL_TARGET_HAS_INCLUDE_NODE_MODULES
		raw.include_node_modules = C.bool(*t.IncludeNodeModules)
	}
	if t.Engines != nil {
		engines := t.Engines.raw()
		pinner.Pin(&engines)
		raw.engines = &engines
	}
	raw.dist_dir, raw.dist_dir_len = borrowString(pinner, t.DistDir)
	if t.PublicURL != nil {
		raw.public_url, raw.public_url_len = borrowSetString(pinner, *t.PublicURL)
	}
	if t.Defines != nil {
		raw.flags |= C.PARCEL_TARGET_HAS_DEFINES
	}
	if len(t.Defines) > 0 {
		defines := make([]C.TargetDefine, 0, len(t.Defines))
		for name, value := range t.Defines {
			var define C.TargetDefine
			define.name, define.name_len = borrowString(pinner, name)
			define.value, define.value_len = borrowString(pinner, value)
			defines = append(defines, define)
		}
		pinner.Pin(&defines[0])
		raw.defines = &defines[0]
		raw.defines_len = C.uintptr_t(len(defines))
	}
	if t.Conditions != 0 || t.CustomConditions != nil {
		raw.flags |= C.PARCEL_TARGET_HAS_CONDITIONS
		raw.conditions = C.ExportsConditions(t.Conditions)
		raw.custom_conditions, raw.custom_conditions_len = borrowConditions(pinner, t.CustomConditions)
	}
}

func (e *Engines) raw() C.Engines {
	version := func(v Version) C.uint16_t {
		return C.uint16_t(v.Major)<<8 | C.uint16_t(v.Minor)
	}
	var raw C.Engines
	raw.size = C.sizeof_Engines
	raw.android = version(e.Browsers.Android)
	raw.chrome = version(e.Browsers.Chrome)
	raw.edge = version(e.Browsers.Edge)
	raw.firefox = version(e.Browsers.Firefox)
	raw.ie = version(e.Browsers.IE)
	raw.ios_saf = version(e.Browsers.IOSSaf)
	raw.opera = version(e.Browsers.Opera)
	raw.safari = version(e.Browsers.Safari)
	raw.samsung = version(e.Browsers.Samsung)
	raw.electron = version(e.Electron)
	raw.node = version(e.Node)
	raw.parcel = version(e.Parcel)
	return raw
}

// borrowString returns s as a struct passed to C holds it, pinned: NULL when it
// is empty.
func borrowString(pinner *runtime.Pinner, s string) (*C.uint8_t, C.uintptr_t) {
	if len(s) > 0 {
		pinner.Pin(unsafe.StringData(s))
	}
	return stringPtr(s), C.uintptr_t(len(s))
}

// borrowSetString is like borrowString, but never NULL, for a field that is
// unset when it is.
func borrowSetString(pinner *runtime.Pinner, s string) (*C.uint8_t, C.uintptr_t) {
	ptr := nonNullPtr(s)
	pinner.Pin(ptr)
	return ptr, C.uintptr_t(len(s))
}

// borrowConditions returns names as a struct passed to C holds them, pinned.
func borrowConditions(pinner *runtime.Pinner, names []string) (*C.CustomCondition, C.uintptr_t) {
	if len(names) == 0 {
		return nil, 0
	}
	conditions := make([]C.CustomCondition, len(names))
	for i, name := range names {
		conditions[i].name, conditions[i].name_len = borrowString(pinner, name)
	}
	pinner.Pin(&conditions[0])
	return &conditions[0], C.uintptr_t(len(conditions))
}

// contentString returns the bytes of content, without copying them.
func contentString(content Content) (string, error) {
	switch content := content.(type) {
	case StringContent:
		if !utf8.ValidString(string(content)) {
			return "", errors.New("its StringContent contains invalid UTF-8")
		}
		return string(content), nil
	case BytesContent:
		return unsafe.String(unsafe.SliceData(content), len(content)), nil
	case nil:
		return "", errors.New("it has no contents")
	default:
		return "", errors.New("its Content is an unsupported implementation")
	}
}
