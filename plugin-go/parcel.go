// Package parcel provides an idiomatic Go API for building Parcel transformer,
// resolver, namer, optimizer, reporter, linker, and entry resolver plugins. Plugins
// import this package, register a plugin with [RegisterPlugin], and export the compiled shared library:
//
//	go build -buildmode=c-shared -o plugin.dylib .
//
// The library exports C entry points which Parcel calls for the plugin type
// selected in its configuration.
//
// plugin.h is auto-copied here from crates/parcel-plugin-abi/plugin.h by that
// crate's build.rs whenever the Rust crate is rebuilt.  To sync it manually
// without a full Cargo build, run from the repo root:
//
//	cp crates/parcel-plugin-abi/plugin.h plugin-go/
package parcel

/*
#include <stdlib.h>
// cgo declares the //export entry points below itself, without plugin.h's
// const qualifiers, so plugin.h must not declare them too.
#define PARCEL_NO_ENTRY_POINT_PROTOTYPES
#include "plugin.h"

// parcel_api is defined in api.c and assigned by parcel_plugin_init2 below.
// Plugins link against no Parcel symbols, so no linker flags are needed on any
// platform. This preamble must stay free of definitions: the file has //export
// directives, so cgo copies it into more than one translation unit.
*/
import "C"
import (
	"cmp"
	"errors"
	"fmt"
	"io/fs"
	"path/filepath"
	"runtime"
	"runtime/cgo"
	"strings"
	"sync"
	"time"
	"unicode/utf8"
	"unsafe"
)

// A plugin is any value implementing one or more of [Transformer], [Resolver],
// [Namer], [Optimizer], [EntryResolver], the linker interfaces ([Linker],
// [ModuleGenerator] and [EntryLinker]) and the reporter interfaces
// ([BuildStartReporter], [BuildSuccessReporter], [BuildFailureReporter] and
// [LogReporter]), returned by the factory passed to [RegisterPlugin]. Parcel calls the method for the role its .parcelrc entry
// gives it, and a plugin used in a role it does not implement fails with a
// diagnostic saying so. A kind of plugin Parcel adds later is a new interface,
// so existing plugins keep compiling.
//
// Parcel calls one plugin from many goroutines at once: transforms and resolves
// run in parallel, as do linkers and optimizers, and log events reach
// [LogReporter] from whichever thread logged them. Guard any state that changes with a mutex or atomics.
//
// The values a method receives, such as *Asset, *Options, *BundleGraph and
// everything obtained from them, are valid only until the method returns. Never
// keep one, in the plugin or in custom content, or use it from a goroutine that
// outlives the call. Inputs Parcel adds later arrive through *Options, which is
// the context of the current call.

// Transformer transforms assets, in place.
type Transformer interface {
	Transform(asset *Asset, options *Options) error
}

// Resolver resolves dependency specifiers. pipeline is the named pipeline in
// the specifier, or "" when it has none. Return the zero ResolveResult to let
// the next resolver try.
type Resolver interface {
	Resolve(dependency *Dependency, specifier, pipeline string, options *Options) (ResolveResult, error)
}

// Loader generates the contents of the virtual modules a Resolver resolves with
// Virtual, when each is transformed, before its transformers: set them with
// asset.SetContent and friends. It's called once for a module, however many
// dependencies resolve to it. Files read through options invalidate only the
// module: a change to one loads and transforms it again, without resolving the
// dependencies on it again.
type Loader interface {
	Load(asset *Asset, options *Options) error
}

// Namer names bundles. Return a path relative to the bundle target's dist
// directory, or "" to let the next namer try.
type Namer interface {
	Name(bundleGraph *BundleGraph, bundle *Bundle, options *Options) (string, error)
}

// Optimizer optimizes packaged bundles. sourceMap is the bundle's JSON (v3)
// source map, or "" when it has none.
type Optimizer interface {
	Optimize(bundleGraph *BundleGraph, bundle *Bundle, contents []byte, sourceMap string, options *Options) (OptimizeResult, error)
}

// A reporter handles build events, implementing one interface per kind of
// event it handles: any of [BuildStartReporter], [BuildSuccessReporter],
// [BuildFailureReporter] and [LogReporter]. Events it implements no interface
// for are skipped, and a kind of event Parcel adds later is a new interface, so
// existing reporters keep compiling. A returned error is printed rather than
// failing the build: a reporter cannot fail a build that produced its output.
//
// Everything an event points at is valid only for the duration of the call it
// was passed to.

// BuildStartReporter is called when a build is about to start, once per build,
// including rebuilds.
type BuildStartReporter interface {
	BuildStart(options *Options) error
}

// BuildSuccessReporter is called when a build finished and wrote its output.
type BuildSuccessReporter interface {
	BuildSuccess(event *BuildSuccess, options *Options) error
}

// BuildFailureReporter is called when a build failed.
type BuildFailureReporter interface {
	BuildFailure(event *BuildFailure, options *Options) error
}

// LogReporter is called for each message Parcel or another plugin logs.
type LogReporter interface {
	Log(event *Log, options *Options) error
}

// OptimizeResult is the content and optional source map returned by an optimizer.
type OptimizeResult struct {
	Contents Content
	// SourceMap is a JSON (v3) source map for Contents. "" removes the bundle's
	// source map.
	SourceMap string
}

// Config is a .parcelrc entry's configuration, passed to the factory given to
// [RegisterPlugin].
type Config struct {
	// Bytes is the entry's options as JSON, nil when it has none.
	Bytes []byte
	// Path is the absolute path of the .parcelrc file whose entry named the
	// plugin. When the entry comes from a config that file extends, this is that
	// config's path.
	Path string
}

// ResolvePath resolves path, as written in the options, against the directory
// of the .parcelrc they came from. An absolute path is returned cleaned.
func (c *Config) ResolvePath(path string) string {
	if filepath.IsAbs(path) {
		return filepath.Clean(path)
	}
	return filepath.Join(filepath.Dir(c.Path), path)
}

// pluginFactory is the registered plugin factory function.
var pluginFactory func(config *Config, options *Options) (any, error)

// RegisterPlugin sets the factory Parcel calls for each .parcelrc entry naming
// the plugin, with that entry's config. The factory returns the plugin: a value
// implementing at least one of [Transformer], [Resolver], [Namer], [Optimizer],
// [EntryResolver], and the linker and reporter interfaces.
//
// Files the factory reads through options, such as with [Options.ReadFile], are
// tracked: when one changes, Parcel starts over and calls the factory again, so
// read configuration files that way rather than with the os package. options is
// valid only until the factory returns.
//
// Call RegisterPlugin once, from an init() function in the plugin's main package.
func RegisterPlugin(factory func(config *Config, options *Options) (any, error)) {
	pluginFactory = factory
}

var errNotRegistered = errors.New("plugin not registered: call parcel.RegisterPlugin in init()")

// pluginAs returns the plugin behind state as a T, the interface for the role
// Parcel is calling it in, or an error naming that role's method when the
// plugin does not implement it.
func pluginAs[T any](state unsafe.Pointer, method string) (T, error) {
	var role T
	if state == nil {
		return role, errNotRegistered
	}
	role, ok := cgo.Handle(*(*C.uintptr_t)(state)).Value().(T)
	if !ok {
		return role, fmt.Errorf("plugin does not implement %s, so it cannot be used in that role", method)
	}
	return role, nil
}

// hasRole reports whether plugin implements any role Parcel can call it in.
func hasRole(plugin any) bool {
	switch plugin.(type) {
	case Transformer, Resolver, Namer, Optimizer, EntryResolver:
		return true
	}
	return isLinker(plugin) || isReporter(plugin)
}

// isReporter reports whether plugin handles any kind of build event.
func isReporter(plugin any) bool {
	switch plugin.(type) {
	case BuildStartReporter, BuildSuccessReporter, BuildFailureReporter, LogReporter:
		return true
	}
	return false
}

// installAPI guards installing the host table: Parcel may initialize several
// .parcelrc entries naming this library at once.
var installAPI sync.Mutex

//export parcel_plugin_init2
func parcel_plugin_init2(args *C.InitArgs, outState *unsafe.Pointer, diag *C.DiagnosticOptions) (status C.InitStatus) {
	if args == nil {
		return C.InitStatus(C.PARCEL_INIT_INCOMPATIBLE)
	}
	// Every field read here is in the first layout, which any Parcel calling
	// parcel_plugin_init2 fills in.
	api := args.api
	defer func() {
		if value := recover(); value != nil {
			status = C.InitStatus(C.PARCEL_INIT_ERROR)
			writeDiagnostic(diag, panicError("init", value))
		}
	}()

	// A different table means two Parcel instances share this library, which
	// cannot work: whichever lost would be calling the other's functions.
	installAPI.Lock()
	compatible := api != nil && bool(C.parcel_api_compatible(&api.header)) && (C.parcel_api == nil || C.parcel_api == api)
	if compatible {
		C.parcel_api = api
	}
	installAPI.Unlock()
	if !compatible {
		return C.InitStatus(C.PARCEL_INIT_INCOMPATIBLE)
	}

	if pluginFactory == nil {
		writeDiagnostic(diag, errNotRegistered)
		return C.InitStatus(C.PARCEL_INIT_ERROR)
	}
	config := &Config{}
	if args.config_len > 0 && args.config != nil {
		config.Bytes = goBytes(unsafe.Pointer(args.config), uintptr(args.config_len))
	}
	if args.config_path_len > 0 && args.config_path != nil {
		config.Path = string(goBytes(unsafe.Pointer(args.config_path), uintptr(args.config_path_len)))
	}
	plugin, err := pluginFactory(config, &Options{ptr: args.options})
	if err == nil && !hasRole(plugin) {
		err = fmt.Errorf("the plugin factory returned %T, which implements none of Transformer, Resolver, Namer, Optimizer, EntryResolver, and the linker and reporter interfaces", plugin)
	}
	if err != nil {
		writeDiagnostic(diag, err)
		return C.InitStatus(C.PARCEL_INIT_ERROR)
	}
	// Store the plugin in a cgo.Handle so it can safely
	// round-trip through C memory. The handle ID lives in a C-allocated block
	// to avoid go vet's uintptr→unsafe.Pointer warning (cgo.Handle is an
	// integer, not a GC pointer, but the tool cannot distinguish the two).
	handle := cgo.NewHandle(plugin)
	p := (*C.uintptr_t)(C.malloc(C.size_t(unsafe.Sizeof(C.uintptr_t(0)))))
	*p = C.uintptr_t(handle)
	if outState != nil {
		*outState = unsafe.Pointer(p)
	}
	return C.InitStatus(C.PARCEL_INIT_OK)
}

//export parcel_plugin_deinit
func parcel_plugin_deinit(state unsafe.Pointer) {
	defer recoverCleanupPanic()
	if state == nil {
		return
	}
	p := (*C.uintptr_t)(state)
	handle := cgo.Handle(*p)
	C.free(state)
	handle.Delete()
}

//export parcel_plugin_transform
func parcel_plugin_transform(asset C.Asset, rawOptions C.Options, state unsafe.Pointer, diag *C.DiagnosticOptions) {
	defer recoverDiagnostic("transform", diag)
	plugin, err := pluginAs[Transformer](state, "Transform")
	if err != nil {
		writeDiagnostic(diag, err)
		return
	}
	a := &Asset{ptr: asset, options: rawOptions}
	opts := &Options{ptr: rawOptions}
	if err := plugin.Transform(a, opts); err != nil {
		writeDiagnostic(diag, err)
	}
}

//export parcel_plugin_resolve
func parcel_plugin_resolve(dep C.Dependency, specifier *C.uint8_t, specifierLen C.uintptr_t, pipeline *C.uint8_t, pipelineLen C.uintptr_t, rawOptions C.Options, result *C.ResolveResult, state unsafe.Pointer, diag *C.DiagnosticOptions) {
	defer recoverDiagnostic("resolve", diag)
	plugin, err := pluginAs[Resolver](state, "Resolve")
	if err != nil {
		writeDiagnostic(diag, err)
		return
	}
	d := &Dependency{ptr: C.Dependency(dep), options: rawOptions}
	spec := goString(unsafe.Pointer(specifier), uintptr(specifierLen))
	pipe := goString(unsafe.Pointer(pipeline), uintptr(pipelineLen))
	opts := &Options{ptr: rawOptions}
	resolution, err := plugin.Resolve(d, spec, pipe, opts)
	if err != nil {
		writeDiagnostic(diag, err)
		return
	}
	if err := writeResolveResult(result, resolution); err != nil {
		writeDiagnostic(diag, err)
	}
}

//export parcel_plugin_load
func parcel_plugin_load(args *C.LoadArgs, state unsafe.Pointer, diag *C.DiagnosticOptions) {
	defer recoverDiagnostic("load", diag)
	plugin, err := pluginAs[Loader](state, "Load")
	if err != nil {
		writeDiagnostic(diag, err)
		return
	}
	// Every field read here is in the first layout, which any Parcel calling
	// parcel_plugin_load fills in.
	a := &Asset{ptr: args.asset, options: args.options}
	opts := &Options{ptr: args.options}
	if err := plugin.Load(a, opts); err != nil {
		writeDiagnostic(diag, err)
	}
}

//export parcel_plugin_name
func parcel_plugin_name(rawGraph C.BundleGraph, rawBundle C.Bundle, rawOptions C.Options, result *C.Buffer, state unsafe.Pointer, diag *C.DiagnosticOptions) {
	defer recoverDiagnostic("name", diag)
	plugin, err := pluginAs[Namer](state, "Name")
	if err != nil {
		writeDiagnostic(diag, err)
		return
	}
	name, err := plugin.Name(
		&BundleGraph{ptr: rawGraph, options: rawOptions},
		&Bundle{ptr: rawBundle, options: rawOptions},
		&Options{ptr: rawOptions},
	)
	if err != nil {
		writeDiagnostic(diag, err)
		return
	}
	if result != nil {
		writeName(result, name)
	}
}

// writeName writes name, text a plugin returned, into buf, unless it is empty.
func writeName(buf *C.Buffer, name string) {
	if len(name) == 0 {
		return
	}
	// Only valid UTF-8 may be marked as such; Parcel checks anything else itself
	// and reports a name it cannot use.
	if utf8.ValidString(name) {
		C.parcel_buffer_write_utf8(buf, stringPtr(name), C.uintptr_t(len(name)))
	} else {
		C.parcel_buffer_write(buf, stringPtr(name), C.uintptr_t(len(name)))
	}
}

//export parcel_plugin_optimize
func parcel_plugin_optimize(rawGraph C.BundleGraph, rawBundle C.Bundle, contents *C.uint8_t, contentsLen C.uintptr_t, sourceMap *C.uint8_t, sourceMapLen C.uintptr_t, rawOptions C.Options, rawResult *C.OptimizeResult, state unsafe.Pointer, diag *C.DiagnosticOptions) {
	defer recoverDiagnostic("optimize", diag)
	plugin, err := pluginAs[Optimizer](state, "Optimize")
	if err != nil {
		writeDiagnostic(diag, err)
		return
	}

	var contentBytes []byte
	if contents != nil && contentsLen > 0 {
		contentBytes = goBytes(unsafe.Pointer(contents), uintptr(contentsLen))
	}
	result, err := plugin.Optimize(
		&BundleGraph{ptr: rawGraph, options: rawOptions},
		&Bundle{ptr: rawBundle, options: rawOptions},
		contentBytes,
		goString(unsafe.Pointer(sourceMap), uintptr(sourceMapLen)),
		&Options{ptr: rawOptions},
	)
	if err != nil {
		writeDiagnostic(diag, err)
		return
	}
	if rawResult == nil {
		return
	}
	// Parcel allocated rawResult and set its size, so write it field by field.
	// Both fields are in the first layout; a field added later must check
	// rawResult.size.
	if err := writeContentBuffer(&rawResult.contents, result.Contents); err != nil {
		writeDiagnostic(diag, err)
		return
	}
	if result.SourceMap != "" {
		if err := writeContentBuffer(&rawResult.source_map, BytesContent(result.SourceMap)); err != nil {
			writeDiagnostic(diag, err)
		}
	}
}

//export parcel_plugin_report
func parcel_plugin_report(rawEvent *C.ReportEvent, rawOptions C.Options, state unsafe.Pointer, diag *C.DiagnosticOptions) {
	defer recoverDiagnostic("report", diag)
	plugin, err := pluginAs[any](state, "")
	if err == nil && !isReporter(plugin) {
		err = errors.New("plugin implements none of BuildStart, BuildSuccess, BuildFailure and Log, so it cannot be used as a reporter")
	}
	if err != nil {
		writeDiagnostic(diag, err)
		return
	}
	// Parcel may be older or newer than this SDK, so the event is only as large
	// as its size says. Every field read below is in the first layout, which ends at
	// changed_asset_count; a smaller event is not one this SDK can make sense of.
	// A field added later needs its own size check before it is read.
	if rawEvent == nil || uintptr(rawEvent.size) < unsafe.Offsetof(rawEvent.changed_asset_count)+unsafe.Sizeof(rawEvent.changed_asset_count) {
		return
	}

	// Only set for the events that carry them, so reading the field on any
	// other event is a nil the plugin cannot reach in the first place.
	var diagnostics *Diagnostics
	if rawEvent.diagnostics != 0 {
		diagnostics = &Diagnostics{ptr: rawEvent.diagnostics}
	}

	options := &Options{ptr: rawOptions}
	switch rawEvent.event_type {
	case C.ReportEventType(C.PARCEL_EVENT_BUILD_START):
		if reporter, ok := plugin.(BuildStartReporter); ok {
			err = reporter.BuildStart(options)
		}

	case C.ReportEventType(C.PARCEL_EVENT_BUILD_SUCCESS):
		reporter, ok := plugin.(BuildSuccessReporter)
		if !ok {
			return
		}
		success := &BuildSuccess{
			BundleGraph: &BundleGraph{ptr: rawEvent.bundle_graph, options: rawOptions},
			BuildTime:   time.Duration(rawEvent.build_time_ms) * time.Millisecond,
		}
		if rawEvent.changed_assets != nil && rawEvent.changed_asset_count > 0 {
			raw := unsafe.Slice(rawEvent.changed_assets, int(rawEvent.changed_asset_count))
			success.ChangedAssets = make([]AssetIndex, len(raw))
			for i, index := range raw {
				success.ChangedAssets[i] = AssetIndex(index)
			}
		}
		err = reporter.BuildSuccess(success, options)

	case C.ReportEventType(C.PARCEL_EVENT_BUILD_FAILURE):
		if reporter, ok := plugin.(BuildFailureReporter); ok {
			err = reporter.BuildFailure(&BuildFailure{Diagnostics: diagnostics}, options)
		}

	case C.ReportEventType(C.PARCEL_EVENT_LOG):
		reporter, ok := plugin.(LogReporter)
		if !ok {
			return
		}
		log := &Log{Level: LogLevel(rawEvent.level), Diagnostics: diagnostics}
		if rawEvent.message != nil {
			log.Message = goString(unsafe.Pointer(rawEvent.message), uintptr(rawEvent.message_len))
		}
		err = reporter.Log(log, options)

	default:
		// An event added to Parcel after this SDK was built. Reporting nothing
		// beats reporting it as the wrong kind of event.
	}

	if err != nil {
		writeDiagnostic(diag, err)
	}
}

func panicError(scope string, value any) error {
	var message string
	switch value := value.(type) {
	case error:
		message = value.Error()
	case string:
		message = value
	default:
		message = fmt.Sprint(value)
	}
	return fmt.Errorf("plugin panicked in %s: %s", scope, message)
}

func recoverDiagnostic(scope string, diagnostic *C.DiagnosticOptions) {
	if value := recover(); value != nil {
		writeDiagnostic(diagnostic, panicError(scope, value))
	}
}

func recoverCleanupPanic() {
	_ = recover()
}

// writeDiagnostic fills a Diagnostic from an error. If err is a *Diagnostic,
// all fields are copied; otherwise only the message is set.
//
// raw is usually one Parcel allocated, whose size Parcel set to the struct it
// was built with, so it is written field by field and its size left alone:
// assigning the whole struct would overwrite size, and run past the end of an
// older Parcel's smaller struct. Every field written here is in the first layout; a field
// added later must check raw.size before writing it.
func writeDiagnostic(raw *C.DiagnosticOptions, err error) {
	writeDiagnosticWithList(raw, err, nil)
}

// writeDiagnosticWithList is writeDiagnostic, building the diagnostic in a list
// and setting raw.diagnostics to it: the one list returns when it is not nil,
// which creates one to log through, or else the out-param's own, which Parcel
// fills in. Parcel only borrows what the list's builders are passed, so nothing
// is allocated.
//
// Should the list reject it, which no Parcel providing parcel_plugin_init2
// does for a diagnostic this builds, the struct's own message is set instead,
// so a failure is never mistaken for success.
func writeDiagnosticWithList(raw *C.DiagnosticOptions, err error, list func() C.Diagnostics) {
	if raw == nil || err == nil {
		return
	}
	var d *Diagnostic
	if !errors.As(err, &d) {
		d = &Diagnostic{Message: err.Error()}
	}
	if d.parcelDiagnostics != 0 {
		raw.diagnostics = d.parcelDiagnostics
		return
	}
	message := d.Message
	if message == "" {
		// Parcel reads a missing message as no diagnostic at all, which would
		// turn this failure into a success.
		message = "unknown error"
	}

	target := raw.diagnostics
	if list != nil {
		target = list()
	}
	if d.buildInList(target, message) {
		raw.diagnostics = target
	} else {
		raw.message = allocBuffer(message)
		raw.severity = C.DiagnosticSeverity(d.Severity)
	}
}

// buildInList builds d, with message, in list. It returns false, having added
// nothing, when Parcel rejects it.
//
// Parcel copies what it keeps before each call returns, so every string is
// passed by reference to d's own. They are pinned, since cgo forbids passing C
// a struct that holds an unpinned pointer into the Go heap.
func (d *Diagnostic) buildInList(list C.Diagnostics, message string) bool {
	var pinner runtime.Pinner
	defer pinner.Unpin()
	borrow := func(s string) (*C.uint8_t, C.uintptr_t) { return borrowString(&pinner, s) }

	var entry C.DiagnosticEntryOptions
	entry.size = C.sizeof_DiagnosticEntryOptions
	entry.severity = C.DiagnosticSeverity(d.Severity)
	entry.message, entry.message_len = borrow(message)
	entry.documentation_url, entry.documentation_url_len = borrow(d.DocumentationURL)
	if !C.parcel_diagnostics_push(list, &entry) {
		return false
	}

	for _, frame := range d.CodeFrames {
		var options C.CodeFrameOptions
		options.size = C.sizeof_CodeFrameOptions
		options.file_path, options.file_path_len = borrow(frame.FilePath)
		options.url, options.url_len = borrow(frame.URL)
		options.code, options.code_len = borrow(frame.Code)
		options.language, options.language_len = borrow(frame.Language)
		C.parcel_diagnostics_add_code_frame(list, &options)
		for _, highlight := range frame.Highlights {
			var options C.CodeHighlightOptions
			options.size = C.sizeof_CodeHighlightOptions
			options.start_line = C.uint32_t(highlight.StartLine)
			options.start_column = C.uint32_t(highlight.StartColumn)
			options.end_line = C.uint32_t(highlight.EndLine)
			options.end_column = C.uint32_t(highlight.EndColumn)
			options.message, options.message_len = borrow(highlight.Message)
			C.parcel_diagnostics_add_code_highlight(list, &options)
		}
	}
	for _, hint := range d.Hints {
		// Passed directly rather than in a struct, so there is nothing to pin.
		C.parcel_diagnostics_add_hint(list, stringPtr(hint), C.uintptr_t(len(hint)))
	}
	return true
}

// allocBuffer copies s into a buffer Parcel allocated, or returns an empty
// buffer for an empty string.
func allocBuffer(s string) C.Buffer {
	if len(s) == 0 {
		return C.Buffer{}
	}
	return C.parcel_buffer_alloc(stringPtr(s), C.uintptr_t(len(s)))
}

// Asset represents the asset being transformed. All methods translate directly
// to the corresponding Parcel C ABI calls.
type Asset struct {
	ptr     C.Asset
	options C.Options
}

// Content reads the asset's content as text. It fails when the content cannot
// be read, or is not valid UTF-8, with an error to return as is: Parcel then
// reports why exactly as it determined it.
func (a *Asset) Content() (string, error) {
	return readContentString(a.ptr, a.options)
}

// ContentBytes reads the asset's content as bytes. It fails when the content
// cannot be read, with an error to return as is.
func (a *Asset) ContentBytes() ([]byte, error) {
	return readContentBytes(a.ptr, a.options)
}

// readContentString reads an asset's content as UTF-8 text.
func readContentString(asset C.Asset, options C.Options) (string, error) {
	var buf C.Buffer
	var diagnostics C.Diagnostics
	if !C.parcel_asset_get_content_utf8(&buf, asset, options, &diagnostics) {
		return "", parcelDiagnosticsError(diagnostics, "Parcel could not read the asset's content")
	}
	return takeBufferString(&buf), nil
}

// readContentBytes reads an asset's content as bytes.
func readContentBytes(asset C.Asset, options C.Options) ([]byte, error) {
	var buf C.Buffer
	var diagnostics C.Diagnostics
	if !C.parcel_asset_get_content(&buf, asset, options, &diagnostics) {
		return nil, parcelDiagnosticsError(diagnostics, "Parcel could not read the asset's content")
	}
	defer C.parcel_buffer_free(&buf)
	return goBytes(unsafe.Pointer(buf.data), uintptr(buf.len)), nil
}

// SetContent replaces the asset content with the given string.
//
// A Go string can hold any bytes. Content that is not valid UTF-8 is stored
// as bytes, as SetContentBytes would, rather than as text.
func (a *Asset) SetContent(content string) {
	// Parcel trusts content passed as UTF-8 without checking it, so only
	// validated content may be.
	if !utf8.ValidString(content) {
		C.parcel_asset_set_content(a.ptr, nonNullPtr(content), C.uintptr_t(len(content)), nil, 0)
		return
	}
	C.parcel_asset_set_content_utf8(a.ptr, nonNullPtr(content), C.uintptr_t(len(content)), nil, 0)
}

// SetContentBytes replaces the asset content with the given byte slice.
func (a *Asset) SetContentBytes(content []byte) {
	ptr := nonNullPtr(unsafe.String(unsafe.SliceData(content), len(content)))
	C.parcel_asset_set_content(a.ptr, ptr, C.uintptr_t(len(content)), nil, 0)
}

// SetContentWithMap replaces the asset content, along with a JSON (v3) source
// map describing it.
//
// The map's sources may be absolute paths, file:// URLs, or paths relative to
// the asset's directory. Parcel composes it with the maps of later transformers,
// so the final bundle maps back to the files this transformer read.
//
// Content that is not valid UTF-8 is stored as bytes, as with SetContent.
func (a *Asset) SetContentWithMap(content string, sourceMap string) {
	// Parcel trusts content passed as UTF-8 without checking it, so only
	// validated content may be.
	if !utf8.ValidString(content) {
		C.parcel_asset_set_content(a.ptr, nonNullPtr(content), C.uintptr_t(len(content)), stringPtr(sourceMap), C.uintptr_t(len(sourceMap)))
		return
	}
	C.parcel_asset_set_content_utf8(a.ptr, nonNullPtr(content), C.uintptr_t(len(content)), stringPtr(sourceMap), C.uintptr_t(len(sourceMap)))
}

// SetContentBytesWithMap replaces the asset content with the given bytes, along
// with a JSON (v3) source map describing them. See [Asset.SetContentWithMap].
func (a *Asset) SetContentBytesWithMap(content []byte, sourceMap string) {
	C.parcel_asset_set_content(a.ptr, nonNullPtr(unsafe.String(unsafe.SliceData(content), len(content))), C.uintptr_t(len(content)), stringPtr(sourceMap), C.uintptr_t(len(sourceMap)))
}

// SourceMap returns the JSON (v3) source map describing the current content, or
// "" if it has none.
//
// This is the map an earlier transformer attached (with [Asset.SetContentWithMap]
// in a native plugin, or setCode(code, map) in a JS one), exactly as it was set:
// its sources may be absolute paths, file:// URLs, or paths relative to the
// asset's directory. Replacing the content without a map drops it, so a
// transformer that edits the content should update this map and pass it back
// with [Asset.SetContentWithMap] to keep the bundle mapping to the original files.
func (a *Asset) SourceMap() string {
	var buf C.Buffer
	C.parcel_asset_get_map(&buf, a.ptr)
	if buf.data == nil {
		return ""
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len))
}

// nonNullPtr is like stringPtr, but never nil: the content setters ignore a null
// pointer, and must still be able to empty an asset.
func nonNullPtr(s string) *C.uint8_t {
	if len(s) == 0 {
		empty := byte(0)
		return (*C.uint8_t)(unsafe.Pointer(&empty))
	}
	return stringPtr(s)
}

// Type returns the asset's type extension (e.g. "js", "css", "txt").
func (a *Asset) Type() string {
	var buf C.Buffer
	C.parcel_asset_get_type(&buf, a.ptr)
	if buf.data == nil {
		return ""
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len))
}

// SetType changes the asset type to the given file extension.
func (a *Asset) SetType(ty string) {
	if len(ty) == 0 {
		return
	}
	ptr := (*C.uint8_t)(unsafe.Pointer(unsafe.StringData(ty)))
	C.parcel_asset_set_type(a.ptr, ptr, C.uintptr_t(len(ty)))
}

// FilePath returns the absolute filesystem path of the source asset.
func (a *Asset) FilePath() string {
	var buf C.Buffer
	C.parcel_asset_get_file_path(&buf, a.ptr, a.options)
	if buf.data == nil {
		return ""
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len))
}

// Query returns the query string from the asset's source URL.
func (a *Asset) Query() string {
	var buf C.Buffer
	C.parcel_asset_get_query(&buf, a.ptr)
	if buf.data == nil {
		return ""
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len))
}

// Pipeline returns the named pipeline (empty string if not set).
func (a *Asset) Pipeline() string {
	var buf C.Buffer
	C.parcel_asset_get_pipeline(&buf, a.ptr)
	if buf.data == nil {
		return ""
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len))
}

// SetPipeline sets the named pipeline. Pass an empty string to clear.
func (a *Asset) SetPipeline(pipeline string) {
	if pipeline == "" {
		C.parcel_asset_set_pipeline(a.ptr, nil, 0)
		return
	}
	ptr := (*C.uint8_t)(unsafe.Pointer(unsafe.StringData(pipeline)))
	C.parcel_asset_set_pipeline(a.ptr, ptr, C.uintptr_t(len(pipeline)))
}

// BundleBehavior returns the asset's bundle behavior.
func (a *Asset) BundleBehavior() BundleBehavior {
	return BundleBehavior(C.parcel_asset_get_bundle_behavior(a.ptr))
}

// SetBundleBehavior sets the asset's bundle behavior.
func (a *Asset) SetBundleBehavior(b BundleBehavior) {
	C.parcel_asset_set_bundle_behavior(a.ptr, C.BundleBehavior(b))
}

// Flags returns the raw AssetFlags bitfield.
func (a *Asset) Flags() AssetFlags {
	return AssetFlags(C.parcel_asset_get_flags(a.ptr))
}

// SetFlags replaces the AssetFlags bitfield.
func (a *Asset) SetFlags(flags AssetFlags) {
	C.parcel_asset_set_flags(a.ptr, C.AssetFlags(flags))
}

// HasFlag reports whether all bits in mask are set in the asset flags.
func (a *Asset) HasFlag(mask AssetFlags) bool {
	return a.Flags()&mask == mask
}

// UniqueKey returns the asset's unique key (empty string if not set).
func (a *Asset) UniqueKey() string {
	var buf C.Buffer
	C.parcel_asset_get_unique_key(&buf, a.ptr)
	if buf.data == nil {
		return ""
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len))
}

// SetUniqueKey sets the asset's unique key. Pass an empty string to clear.
func (a *Asset) SetUniqueKey(key string) {
	if key == "" {
		C.parcel_asset_set_unique_key(a.ptr, nil, 0)
		return
	}
	ptr := (*C.uint8_t)(unsafe.Pointer(unsafe.StringData(key)))
	C.parcel_asset_set_unique_key(a.ptr, ptr, C.uintptr_t(len(key)))
}

// Target returns the target configuration for this asset (read-only).
func (a *Asset) Target() *Target {
	return &Target{ptr: C.parcel_asset_get_target(a.ptr), options: a.options}
}

// DependencyCount returns the number of dependencies the asset has so far.
func (a *Asset) DependencyCount() int {
	return int(C.parcel_asset_get_dependency_count(a.ptr))
}

// Dependency returns the dependency at index. It is invalid after the next
// [Asset.AddDependency].
func (a *Asset) Dependency(index int) (*Dependency, bool) {
	raw := C.parcel_asset_get_dependency(a.ptr, C.uintptr_t(index))
	if raw == 0 {
		return nil, false
	}
	return &Dependency{ptr: raw, options: a.options}, true
}

// Dependencies returns the asset's dependencies so far: those earlier
// transformers added, and this one. They are invalid after the next
// [Asset.AddDependency].
func (a *Asset) Dependencies() []*Dependency {
	count := a.DependencyCount()
	dependencies := make([]*Dependency, 0, count)
	for index := 0; index < count; index++ {
		if dependency, ok := a.Dependency(index); ok {
			dependencies = append(dependencies, dependency)
		}
	}
	return dependencies
}

// AddDependency appends a dependency to the asset. The dependency inherits the
// asset's target.
//
// It fails when Parcel cannot honor dep, e.g. because it uses a [SpecifierType],
// [Priority], [BundleBehavior], or [ImportType] value this version of Parcel does
// not support.
func (a *Asset) AddDependency(dep DependencyOptions) error {
	var cDep C.DependencyOptions
	var pinner runtime.Pinner
	defer pinner.Unpin()
	dep.writeRaw(&cDep, &pinner)
	if !C.parcel_asset_add_dependency(a.ptr, &cDep) {
		return fmt.Errorf("Parcel could not add the dependency %q: it uses an option this version of Parcel does not support.", dep.Specifier)
	}
	return nil
}

// Resolve resolves dep with the configured resolver plugins, exactly as if it
// had been added with [Asset.AddDependency], without adding it.
//
// from is the absolute path of the file containing the import, when that is not
// the asset itself, e.g. a Sass partial the asset pulled in. Pass "" to resolve
// from the asset. Every file the resolvers read or probe invalidates the asset,
// so the transform re-runs when the result would change.
//
// It returns the zero ResolveResult when no resolver claimed the dependency. It
// returns an error when one failed, which carries the diagnostics the resolver
// reported, so returning it reports them unchanged, or when Parcel cannot honor
// dep. Only available while transforming.
func (a *Asset) Resolve(dep DependencyOptions, from string) (ResolveResult, error) {
	failed := fmt.Errorf("could not resolve %q", dep.Specifier)
	var cDep C.DependencyOptions
	var pinner runtime.Pinner
	defer pinner.Unpin()
	dep.writeRaw(&cDep, &pinner)
	// The result is ours to allocate: zeroed, with the size this SDK was built
	// with, so Parcel writes only the fields both sides know.
	var raw C.ResolveResult
	raw.size = C.sizeof_ResolveResult
	var diagnostics C.Diagnostics
	resolved := C.parcel_asset_resolve(a.ptr, a.options, &cDep, stringPtr(from), C.uintptr_t(len(from)), &raw, &diagnostics)
	// Taken whatever the outcome, so the buffers are always freed.
	filePath := string(bufferBytes(&raw.file_path))
	pipeline := string(bufferBytes(&raw.pipeline))
	if !resolved {
		return ResolveResult{}, parcelDiagnosticsError(diagnostics, failed.Error())
	}

	switch raw.resolution_type {
	case C.PARCEL_RESOLUTION_FILE_PATH:
		return Resolved(filePath, pipeline), nil
	case C.PARCEL_RESOLUTION_EXTERNAL:
		return External(), nil
	case C.PARCEL_RESOLUTION_EXCLUDED:
		return Excluded(), nil
	case C.PARCEL_RESOLUTION_GENERATED:
		return Generated(), nil
	case C.PARCEL_RESOLUTION_NONE:
		return ResolveResult{}, nil
	default:
		// A kind of resolution this SDK predates, which a plugin cannot act on.
		return ResolveResult{}, failed
	}
}

// writeRaw fills raw, which must be zeroed, with dep. It sets size to what this
// SDK was built with: a field a newer SDK adds lands where an older Parcel
// expects zero bytes, and it rejects anything else there rather than ignore a
// setting it does not understand. Go's zero value covers padding too.
//
// What it points to is pinned, since cgo forbids passing C a struct that holds an
// unpinned pointer into the Go heap.
func (dep *DependencyOptions) writeRaw(raw *C.DependencyOptions, pinner *runtime.Pinner) {
	raw.size = C.sizeof_DependencyOptions
	raw.specifier, raw.specifier_len = borrowString(pinner, dep.Specifier)
	raw.specifier_type = C.SpecifierType(dep.SpecifierType)
	raw.priority = C.Priority(dep.Priority)
	raw.bundle_behavior = C.BundleBehavior(dep.BundleBehavior)
	raw.flags = C.DependencyFlags(dep.Flags)
	raw.conditions = C.ExportsConditions(dep.Conditions)
	raw.import_type = C.ImportType(dep.ImportType)
	raw.custom_conditions, raw.custom_conditions_len = borrowConditions(pinner, dep.CustomConditions)
	if dep.Environment != nil {
		raw.has_environment = true
		raw.environment = C.EnvironmentFFI(*dep.Environment)
	}
}

// customConditions reads the count conditions get returns into buffers.
func customConditions(count int, get func(buf *C.Buffer, index int)) []string {
	if count == 0 {
		return nil
	}
	names := make([]string, 0, count)
	for i := 0; i < count; i++ {
		var buf C.Buffer
		get(&buf, i)
		if buf.data == nil {
			continue
		}
		names = append(names, goString(unsafe.Pointer(buf.data), uintptr(buf.len)))
		C.parcel_buffer_free(&buf)
	}
	return names
}

// AddExportSymbol registers an exported symbol name (e.g. "default", "foo", "*").
func (a *Asset) AddExportSymbol(name string) {
	if len(name) == 0 {
		return
	}
	ptr := (*C.uint8_t)(unsafe.Pointer(unsafe.StringData(name)))
	C.parcel_asset_add_export_symbol(a.ptr, ptr, C.uintptr_t(len(name)))
}

// ── Dependency ─────────────────────────────────────────────────────────────

// Dependency provides read-only access to a Parcel dependency.
type Dependency struct {
	ptr     C.Dependency
	options C.Options
}

// Specifier returns the raw module specifier (e.g. "custom:greeting").
func (d *Dependency) Specifier() string {
	var buf C.Buffer
	C.parcel_dep_get_specifier(&buf, d.ptr)
	if buf.data == nil {
		return ""
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len))
}

// SpecifierType returns the specifier type.
func (d *Dependency) SpecifierType() SpecifierType {
	return SpecifierType(C.parcel_dep_get_specifier_type(d.ptr))
}

// Priority returns the dependency priority.
func (d *Dependency) Priority() Priority {
	return Priority(C.parcel_dep_get_priority(d.ptr))
}

// BundleBehavior returns the bundle behavior.
func (d *Dependency) BundleBehavior() BundleBehavior {
	return BundleBehavior(C.parcel_dep_get_bundle_behavior(d.ptr))
}

// Flags returns the raw DependencyFlags bitfield.
func (d *Dependency) Flags() DependencyFlags {
	return DependencyFlags(C.parcel_dep_get_flags(d.ptr))
}

// Conditions returns the package exports and imports conditions bitfield.
func (d *Dependency) Conditions() ExportsConditions {
	return ExportsConditions(C.parcel_dep_get_conditions(d.ptr))
}

// CustomConditions returns the names of the dependency's package exports
// conditions without an ExportsConditions flag, e.g. a framework's. None when
// Parcel is too old to report them.
func (d *Dependency) CustomConditions() []string {
	return customConditions(int(C.parcel_dep_get_custom_condition_count(d.ptr)), func(buf *C.Buffer, index int) {
		C.parcel_dep_get_custom_condition(buf, d.ptr, C.uintptr_t(index))
	})
}

// ImportType returns how the importing asset uses the resolved one.
func (d *Dependency) ImportType() ImportType {
	return ImportType(C.parcel_dep_get_import_type(d.ptr))
}

// SourcePath returns the absolute path of the file that contains this import.
func (d *Dependency) SourcePath() string {
	var buf C.Buffer
	C.parcel_dep_get_source_path(&buf, d.ptr, d.options)
	if buf.data == nil {
		return ""
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len))
}

// ResolveFrom returns the base path for resolving the specifier.
func (d *Dependency) ResolveFrom() string {
	var buf C.Buffer
	C.parcel_dep_get_resolve_from(&buf, d.ptr, d.options)
	if buf.data == nil {
		return ""
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len))
}

// Target returns the target configuration for this dependency.
func (d *Dependency) Target() *Target {
	return &Target{ptr: C.parcel_dep_get_target(d.ptr), options: d.options}
}

// ── ResolveResult ───────────────────────────────────────────────────────────

type resolveResultKind uint8

const (
	resolveResultNone resolveResultKind = iota
	resolveResultFilePath
	resolveResultExternal
	resolveResultExcluded
	resolveResultGenerated
)

// ResolveResult is the outcome of resolving a dependency. Its zero value
// continues to the next resolver.
type ResolveResult struct {
	kind     resolveResultKind
	filePath string
	pipeline string
	load     bool
	// Strings rather than slices, so that results stay comparable with ==.
	code    string
	hasCode bool
	tags    string
}

// Resolved returns a result for an absolute file path and optional transformer
// pipeline. Pass an empty pipeline when no pipeline is needed.
func Resolved(filePath, pipeline string) ResolveResult {
	return ResolveResult{
		kind:     resolveResultFilePath,
		filePath: filePath,
		pipeline: pipeline,
	}
}

// Virtual returns a result for a virtual module at an absolute file path, whose
// contents the plugin generates with its Loader when the module is transformed.
// The path only names it: Parcel takes its type from the extension and resolves
// relative imports in it from its directory, but never reads it, so the file
// need not exist. The contents are generated once however many dependencies
// resolve to the module, and what Load reads invalidates only the module.
func Virtual(filePath, pipeline string) ResolveResult {
	return ResolveResult{
		kind:     resolveResultFilePath,
		filePath: filePath,
		pipeline: pipeline,
		load:     true,
	}
}

// External returns a result that marks the dependency as external (not bundled).
func External() ResolveResult {
	return ResolveResult{kind: resolveResultExternal}
}

// Excluded returns a result that silently excludes the dependency from the bundle.
func Excluded() ResolveResult {
	return ResolveResult{kind: resolveResultExcluded}
}

// Generated returns a result for a module the resolver generates once the bundle
// graph is complete, e.g. one listing assets a framework found in it. There's no
// file. The resolver must also be a [ModuleGenerator].
func Generated() ResolveResult {
	return ResolveResult{kind: resolveResultGenerated}
}

// WithCode returns the result as a module the resolver generates, whose contents
// are code. Its file path then only names it, as for [Virtual], which it
// replaces: Parcel never reads it, so the file need not exist. Only meaningful
// for a file; any other result is returned unchanged.
//
// The contents are generated for every dependency that resolves to the module,
// and the files read generating them invalidate the assets with those
// dependencies, so prefer Virtual for a module that's costly to generate or reads
// files.
func (r ResolveResult) WithCode(code string) ResolveResult {
	if r.kind == resolveResultFilePath {
		r.code, r.hasCode, r.load = code, true, false
	}
	return r
}

// WithTag returns the result with the resolved asset tagged with tag, e.g. to
// mark a module the resolver generates for a linker to find in the bundle graph.
// Only meaningful for a file; any other result is returned unchanged. See [Tag].
func (r ResolveResult) WithTag(tag Tag) ResolveResult {
	if r.kind == resolveResultFilePath && !r.HasTag(tag) {
		r.tags += string(tag.id[:])
	}
	return r
}

// HasTag reports whether [ResolveResult.WithTag] added tag.
func (r ResolveResult) HasTag(tag Tag) bool {
	for i := 0; i < len(r.tags); i += len(tag.id) {
		if r.tags[i:i+len(tag.id)] == string(tag.id[:]) {
			return true
		}
	}
	return false
}

// FilePath returns the resolved absolute file path, and false when the result
// is not a file.
func (r ResolveResult) FilePath() (string, bool) {
	return r.filePath, r.kind == resolveResultFilePath
}

// Pipeline returns the transformer pipeline the resolver chose for a file, or "".
func (r ResolveResult) Pipeline() string {
	return r.pipeline
}

// IsVirtual reports whether the result is a virtual module, which the plugin's
// Loader generates.
func (r ResolveResult) IsVirtual() bool {
	return r.load
}

// Code returns the contents [ResolveResult.WithCode] set, and false when it has
// none.
func (r ResolveResult) Code() (string, bool) {
	return r.code, r.hasCode
}

// IsGenerated reports whether the result is a module its resolver generates from
// the bundle graph.
func (r ResolveResult) IsGenerated() bool {
	return r.kind == resolveResultGenerated
}

// IsExternal reports whether the dependency is external (not bundled).
func (r ResolveResult) IsExternal() bool {
	return r.kind == resolveResultExternal
}

// IsExcluded reports whether the dependency is excluded from the bundle.
func (r ResolveResult) IsExcluded() bool {
	return r.kind == resolveResultExcluded
}

func writeResolveResult(raw *C.ResolveResult, result ResolveResult) error {
	if raw == nil {
		return nil
	}

	// Parcel allocated raw and set its size, so it is written field by field,
	// leaving size alone. Those past the first layout are checked against raw.size
	// first, so an error leaves nothing written.
	size := uintptr(raw.size)
	if result.load && size < unsafe.Offsetof(raw.load)+unsafe.Sizeof(raw.load) {
		return errors.New("this version of Parcel does not support resolvers that load virtual modules")
	}
	if result.hasCode && size < unsafe.Offsetof(raw.code)+unsafe.Sizeof(raw.code) {
		return errors.New("this version of Parcel does not support resolvers that generate code")
	}
	if len(result.tags) > 0 && size < unsafe.Offsetof(raw.tags)+unsafe.Sizeof(raw.tags) {
		return errors.New("this version of Parcel does not support resolvers that tag assets")
	}
	if result.hasCode && size < unsafe.Offsetof(raw.has_code)+unsafe.Sizeof(raw.has_code) && result.code == "" {
		return errors.New("this version of Parcel does not support resolvers that generate empty code")
	}

	switch result.kind {
	case resolveResultFilePath:
		raw.resolution_type = C.PARCEL_RESOLUTION_FILE_PATH
		raw.file_path = allocBuffer(result.filePath)
		raw.pipeline = allocBuffer(result.pipeline)
		if result.hasCode {
			raw.code = allocBuffer(result.code)
			// An empty buffer is the same as none.
			if result.code == "" {
				raw.has_code = true
			}
		}
		if len(result.tags) > 0 {
			raw.tags = allocBuffer(result.tags)
		}
		if result.load {
			raw.load = true
		}
	case resolveResultExternal:
		raw.resolution_type = C.PARCEL_RESOLUTION_EXTERNAL
	case resolveResultExcluded:
		raw.resolution_type = C.PARCEL_RESOLUTION_EXCLUDED
	case resolveResultGenerated:
		raw.resolution_type = C.PARCEL_RESOLUTION_GENERATED
	default:
		raw.resolution_type = C.PARCEL_RESOLUTION_NONE
	}
	return nil
}

// ── Target ─────────────────────────────────────────────────────────────────

// Target holds read-only information about the build target for an asset.
type Target struct {
	ptr     C.Target
	options C.Options
}

// Environment returns the target execution environment.
func (t *Target) Environment() Environment {
	return Environment(C.parcel_target_get_environment(t.ptr))
}

// Conditions returns the package exports conditions the target's code is
// resolved with, besides its environment's, that have a flag.
func (t *Target) Conditions() ExportsConditions {
	return ExportsConditions(C.parcel_target_get_conditions(t.ptr))
}

// CustomConditions returns the names of the target's package exports
// conditions without an ExportsConditions flag, e.g. a framework's.
func (t *Target) CustomConditions() []string {
	return customConditions(int(C.parcel_target_get_custom_condition_count(t.ptr)), func(buf *C.Buffer, index int) {
		C.parcel_target_get_custom_condition(buf, t.ptr, C.uintptr_t(index))
	})
}

// OutputFormat returns the output module format.
func (t *Target) OutputFormat() OutputFormat {
	return OutputFormat(C.parcel_target_get_output_format(t.ptr))
}

// SourceType returns whether the target expects module or script source.
func (t *Target) SourceType() SourceType {
	return SourceType(C.parcel_target_get_source_type(t.ptr))
}

// EnvFlags returns the environment flags bitfield.
func (t *Target) EnvFlags() EnvironmentFlags {
	return EnvironmentFlags(C.parcel_target_get_env_flags(t.ptr))
}

// PublicURL returns the public URL (e.g. "/" or "https://cdn.example.com/").
func (t *Target) PublicURL() string {
	var buf C.Buffer
	C.parcel_target_get_public_url(&buf, t.ptr)
	if buf.data == nil {
		return ""
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len))
}

// DistDir returns the absolute path of the dist directory.
func (t *Target) DistDir() string {
	var buf C.Buffer
	C.parcel_target_get_dist_dir(&buf, t.ptr, t.options)
	if buf.data == nil {
		return ""
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len))
}

// Engines returns the minimum engine versions the target supports.
func (t *Target) Engines() Engines {
	// Ours to allocate: zeroed, with the size this SDK was built with, so Parcel
	// writes only the fields both sides know.
	var raw C.Engines
	raw.size = C.sizeof_Engines
	C.parcel_target_get_engines(&raw, t.ptr)
	return Engines{
		Browsers: Browsers{
			Android: versionFromRaw(raw.android),
			Chrome:  versionFromRaw(raw.chrome),
			Edge:    versionFromRaw(raw.edge),
			Firefox: versionFromRaw(raw.firefox),
			IE:      versionFromRaw(raw.ie),
			IOSSaf:  versionFromRaw(raw.ios_saf),
			Opera:   versionFromRaw(raw.opera),
			Safari:  versionFromRaw(raw.safari),
			Samsung: versionFromRaw(raw.samsung),
		},
		Electron: versionFromRaw(raw.electron),
		Node:     versionFromRaw(raw.node),
		Parcel:   versionFromRaw(raw.parcel),
	}
}

// Engines holds the minimum engine versions a [Target] supports. An engine the
// target does not specify is the zero [Version].
type Engines struct {
	Browsers Browsers
	Electron Version
	Node     Version
	Parcel   Version
}

// Browsers holds the minimum browser versions a [Target] supports, resolved
// from its browserslist query. A browser it does not support is the zero
// [Version].
type Browsers struct {
	Android Version
	Chrome  Version
	Edge    Version
	Firefox Version
	IE      Version
	IOSSaf  Version
	Opera   Version
	Safari  Version
	Samsung Version
}

// Version is a major.minor engine version. The zero Version means the engine
// is not specified.
type Version struct {
	Major uint8
	Minor uint8
}

// versionFromRaw unpacks the ABI's major<<8 | minor, where zero means unset.
func versionFromRaw(raw C.uint16_t) Version {
	return Version{Major: uint8(raw >> 8), Minor: uint8(raw & 0xff)}
}

// IsZero reports whether v is the zero Version, i.e. not specified.
func (v Version) IsZero() bool {
	return v == Version{}
}

// Compare returns -1, 0 or +1 depending on whether v is older than, the same
// as, or newer than other.
func (v Version) Compare(other Version) int {
	if v.Major != other.Major {
		return cmp.Compare(v.Major, other.Major)
	}
	return cmp.Compare(v.Minor, other.Minor)
}

// String formats v as "major.minor".
func (v Version) String() string {
	return fmt.Sprintf("%d.%d", v.Major, v.Minor)
}

// ── Diagnostic ─────────────────────────────────────────────────────────────

// DiagnosticSeverity controls how a plugin diagnostic is treated.
type DiagnosticSeverity uint8

const (
	SeverityError       DiagnosticSeverity = 0
	SeverityWarning     DiagnosticSeverity = 1
	SeveritySourceError DiagnosticSeverity = 2
	SeverityInfo        DiagnosticSeverity = 3
)

// Diagnostic is a structured error or warning returned by a plugin.
// It implements the error interface so it can be returned directly from
// transform and resolve functions.
//
// Example:
//
//	return &parcel.Diagnostic{
//	    Message: "unsupported syntax",
//	    CodeFrames: []parcel.CodeFrame{{
//	        FilePath:   asset.FilePath(),
//	        Highlights: []parcel.CodeHighlight{{StartLine: 10, StartColumn: 5}},
//	    }},
//	    Hints: []string{"remove the unsupported feature"},
//	}
type Diagnostic struct {
	Message  string
	Severity DiagnosticSeverity
	// CodeFrames are excerpts of the code the diagnostic is about.
	CodeFrames []CodeFrame
	// Hints are suggestions for fixing the problem.
	Hints []string
	// DocumentationURL optionally links to documentation about the diagnostic.
	DocumentationURL string

	// parcelDiagnostics are diagnostics Parcel reported during this call, such
	// as why a read failed, which this diagnostic stands for. Returned from a
	// plugin method, it fails with exactly those, and none of its other fields
	// are reported.
	parcelDiagnostics C.Diagnostics
}

// parcelDiagnosticsError stands for the diagnostics Parcel reported in list. Its
// message is the first one's, for printing, or fallback when there are none.
func parcelDiagnosticsError(list C.Diagnostics, fallback string) *Diagnostic {
	if list == 0 {
		return &Diagnostic{Message: fallback}
	}
	var buf C.Buffer
	C.parcel_diagnostic_get_message(&buf, list, 0)
	return &Diagnostic{Message: takeBufferString(&buf), parcelDiagnostics: list}
}

// Error implements the error interface.
func (d *Diagnostic) Error() string { return d.Message }

// ── Types ──────────────────────────────────────────────────────────────────

// BundleBehavior controls how the asset's bundle is output.
type BundleBehavior uint8

const (
	BundleBehaviorNone     BundleBehavior = 0
	BundleBehaviorInline   BundleBehavior = 1
	BundleBehaviorIsolated BundleBehavior = 2
)

// SpecifierType describes how a dependency specifier is interpreted.
type SpecifierType uint8

const (
	SpecifierTypeESM      SpecifierType = 0
	SpecifierTypeCommonJS SpecifierType = 1
	SpecifierTypeURL      SpecifierType = 2
	SpecifierTypeCustom   SpecifierType = 3
)

// Priority determines when the dependency is loaded.
type Priority uint8

const (
	PrioritySync     Priority = 0
	PriorityParallel Priority = 1
	PriorityLazy     Priority = 2
)

// ImportType is what a dependency evaluates to in the code that imports it. A file
// imported as ImportTypeJavaScript, the default, must have a transformer that turns it
// into JavaScript, or it is an error. Other import types, such as ImportTypeURL, can
// reference any file.
type ImportType uint8

const (
	ImportTypeJavaScript ImportType = 0
	ImportTypeStyleSheet ImportType = 1
	ImportTypeURL        ImportType = 2
	ImportTypeText       ImportType = 3
	ImportTypeBytes      ImportType = 4
	// ImportTypeNone builds the file, as a bundle of its own in its environment,
	// but the importer never loads it, and no linker is asked about it. E.g. to
	// include a browser module's server functions in the server's build.
	ImportTypeNone ImportType = 5
	// ImportTypeAssets is the files that load the module in a page, for a server
	// to render tags for: an object with scripts, preloads and styles, each a list
	// of objects with the file's url. The importer never loads the module. In the
	// importer's own environment, make the dependency BundleBehaviorIsolated so the
	// module gets a bundle group of its own.
	ImportTypeAssets ImportType = 6
)

// AssetFlags is a bitfield of asset state flags.
type AssetFlags uint32

const (
	AssetFlagIsSource            AssetFlags = 1 << 0
	AssetFlagSideEffects         AssetFlags = 1 << 1
	AssetFlagIsBundleSplittable  AssetFlags = 1 << 2
	AssetFlagLargeBlob           AssetFlags = 1 << 3
	AssetFlagHasCJSExports       AssetFlags = 1 << 4
	AssetFlagStaticExports       AssetFlags = 1 << 5
	AssetFlagShouldWrap          AssetFlags = 1 << 6
	AssetFlagIsConstantModule    AssetFlags = 1 << 7
	AssetFlagHasNodeReplacements AssetFlags = 1 << 8
	AssetFlagHasSymbols          AssetFlags = 1 << 9
	AssetFlagIsHTMLAttr          AssetFlags = 1 << 10
	AssetFlagIsHTMLTag           AssetFlags = 1 << 11
	AssetFlagIsESM               AssetFlags = 1 << 12
)

// DependencyFlags is a bitfield of dependency flags.
type DependencyFlags uint16

const (
	DependencyFlagEntry           DependencyFlags = 1 << 0
	DependencyFlagOptional        DependencyFlags = 1 << 1
	DependencyFlagNeedsStableName DependencyFlags = 1 << 2
	DependencyFlagIsWebWorker     DependencyFlags = 1 << 3
	DependencyFlagSideEffects     DependencyFlags = 1 << 4
	DependencyFlagMacro           DependencyFlags = 1 << 5
)

// ExportsConditions is a bitfield of conditions used when resolving package
// exports and imports fields.
type ExportsConditions uint32

const (
	ExportsConditionImport      ExportsConditions = 1 << 0
	ExportsConditionRequire     ExportsConditions = 1 << 1
	ExportsConditionModule      ExportsConditions = 1 << 2
	ExportsConditionNode        ExportsConditions = 1 << 3
	ExportsConditionBrowser     ExportsConditions = 1 << 4
	ExportsConditionWorker      ExportsConditions = 1 << 5
	ExportsConditionWorklet     ExportsConditions = 1 << 6
	ExportsConditionElectron    ExportsConditions = 1 << 7
	ExportsConditionDevelopment ExportsConditions = 1 << 8
	ExportsConditionProduction  ExportsConditions = 1 << 9
	ExportsConditionTypes       ExportsConditions = 1 << 10
	ExportsConditionDefault     ExportsConditions = 1 << 11
	ExportsConditionStyle       ExportsConditions = 1 << 12
	ExportsConditionSass        ExportsConditions = 1 << 13
	ExportsConditionLess        ExportsConditions = 1 << 14
	ExportsConditionStylus      ExportsConditions = 1 << 15
	ExportsConditionReactServer ExportsConditions = 1 << 16
	ExportsConditionSource      ExportsConditions = 1 << 17
)

// DependencyOptions describes a dependency to be added from a transformer.
type DependencyOptions struct {
	Specifier      string
	SpecifierType  SpecifierType
	Priority       Priority
	BundleBehavior BundleBehavior
	Flags          DependencyFlags
	Conditions     ExportsConditions
	ImportType     ImportType
	// CustomConditions are package exports conditions without an
	// ExportsConditions flag to resolve the dependency with, e.g. a framework's.
	CustomConditions []string
	// Environment is the environment the dependency is resolved and built in, as
	// with the `with {env: '...'}` import attribute, or nil for the asset's. With
	// ImportTypeNone, this includes code in another environment's build without the
	// asset loading it. Set it with [Ptr].
	Environment *Environment
}

// Environment represents the target execution environment.
type Environment uint8

const (
	EnvironmentBrowser          Environment = 0
	EnvironmentWebWorker        Environment = 1
	EnvironmentServiceWorker    Environment = 2
	EnvironmentWorklet          Environment = 3
	EnvironmentNode             Environment = 4
	EnvironmentElectronMain     Environment = 5
	EnvironmentElectronRenderer Environment = 6
	// Deprecated: reserved, and never returned. Use EnvironmentBrowser.
	EnvironmentReactClient Environment = 7
	// Deprecated: reserved, and never returned. Use the server's runtime, e.g. EnvironmentNode, with
	// the react-server condition.
	EnvironmentReactServer Environment = 8
	EnvironmentBun         Environment = 9
	EnvironmentDeno        Environment = 10
	// EnvironmentWorkerd is Cloudflare Workers.
	EnvironmentWorkerd Environment = 11
)

// OutputFormat represents the output module format.
type OutputFormat uint8

const (
	OutputFormatGlobal   OutputFormat = 0
	OutputFormatCommonJS OutputFormat = 1
	OutputFormatESModule OutputFormat = 2
)

// SourceType indicates whether the target expects ES module or script source.
type SourceType uint8

const (
	SourceTypeModule SourceType = 0
	SourceTypeScript SourceType = 1
)

// ── Reporter events ─────────────────────────────────────────────────────────

// LogLevel is the level of a log event, and of a message passed to
// [Options.Log].
type LogLevel uint8

const (
	LogNone    LogLevel = 0
	LogError   LogLevel = 1
	LogWarn    LogLevel = 2
	LogInfo    LogLevel = 3
	LogVerbose LogLevel = 4
)

// String returns the level's lowercase name.
func (l LogLevel) String() string {
	switch l {
	case LogError:
		return "error"
	case LogWarn:
		return "warn"
	case LogInfo:
		return "info"
	case LogVerbose:
		return "verbose"
	}
	return "unknown"
}

// BuildSuccess is a build that finished and wrote its output, passed to
// [BuildSuccessReporter].
type BuildSuccess struct {
	BundleGraph *BundleGraph
	// BuildTime is how long the build took.
	BuildTime time.Duration
	// ChangedAssets holds the assets transformed by this build. On a full build,
	// that is every asset.
	ChangedAssets []AssetIndex
}

// BuildFailure is a build that failed, passed to [BuildFailureReporter]. The
// same diagnostics are returned to whoever asked for the build.
type BuildFailure struct {
	Diagnostics *Diagnostics
}

// Log is a message from Parcel or from another plugin, passed to [LogReporter].
type Log struct {
	Level LogLevel
	// Message is empty when the event carries diagnostics instead.
	Message string
	// Diagnostics is nil when the event carries a message instead.
	Diagnostics *Diagnostics
}

// Diagnostics is the list of diagnostics a [BuildFailure] or [Log] event carries.
type Diagnostics struct {
	ptr C.DiagnosticsRef
}

// Len returns how many diagnostics the event carries.
func (d *Diagnostics) Len() int {
	if d == nil || d.ptr == 0 {
		return 0
	}
	return int(C.parcel_diagnostics_get_count(d.ptr))
}

// At returns the diagnostic at index, and false if index is out of range.
func (d *Diagnostics) At(index int) (DiagnosticInfo, bool) {
	if index < 0 || index >= d.Len() {
		return DiagnosticInfo{}, false
	}
	return DiagnosticInfo{diagnostics: d.ptr, index: C.uintptr_t(index)}, true
}

// All returns every diagnostic in the list.
func (d *Diagnostics) All() []DiagnosticInfo {
	count := d.Len()
	out := make([]DiagnosticInfo, 0, count)
	for index := 0; index < count; index++ {
		if info, ok := d.At(index); ok {
			out = append(out, info)
		}
	}
	return out
}

// DiagnosticInfo is one diagnostic within a [Diagnostics] list.
type DiagnosticInfo struct {
	diagnostics C.DiagnosticsRef
	index       C.uintptr_t
}

// Message returns the diagnostic's message.
func (d DiagnosticInfo) Message() string {
	var buf C.Buffer
	C.parcel_diagnostic_get_message(&buf, d.diagnostics, d.index)
	return takeBufferString(&buf)
}

// Severity returns the diagnostic's severity.
func (d DiagnosticInfo) Severity() DiagnosticSeverity {
	return DiagnosticSeverity(C.parcel_diagnostic_get_severity(d.diagnostics, d.index))
}

// Origin returns the name of the plugin the diagnostic came from, or an empty
// string when it recorded none.
func (d DiagnosticInfo) Origin() string {
	var buf C.Buffer
	C.parcel_diagnostic_get_origin(&buf, d.diagnostics, d.index)
	return takeBufferString(&buf)
}

// Hints returns the diagnostic's hints.
func (d DiagnosticInfo) Hints() []string {
	count := int(C.parcel_diagnostic_get_hint_count(d.diagnostics, d.index))
	out := make([]string, 0, count)
	for hint := 0; hint < count; hint++ {
		var buf C.Buffer
		C.parcel_diagnostic_get_hint(&buf, d.diagnostics, d.index, C.uintptr_t(hint))
		out = append(out, takeBufferString(&buf))
	}
	return out
}

// DocumentationURL returns a URL to documentation about the diagnostic, or ""
// when it has none.
func (d DiagnosticInfo) DocumentationURL() string {
	var buf C.Buffer
	C.parcel_diagnostic_get_documentation_url(&buf, d.diagnostics, d.index)
	return takeBufferString(&buf)
}

// CodeFrame is an excerpt of a file a diagnostic is about, with parts of it
// highlighted.
type CodeFrame struct {
	// FilePath is the absolute path of the file, when it is one on disk.
	FilePath string
	// URL is the URL of the file, e.g. a file: URL, when the frame names one.
	URL string
	// Code is the code to show, when it differs from the file's contents.
	Code string
	// Language is the code's language, as a file extension, when known.
	Language   string
	Highlights []CodeHighlight
}

// CodeHighlight is a highlighted range in a [CodeFrame]. Lines and columns are
// 1-based, and the end is the last highlighted character. An EndLine of 0
// highlights just the character at the start.
type CodeHighlight struct {
	StartLine   uint32
	StartColumn uint32
	EndLine     uint32
	EndColumn   uint32
	// Message is shown at the highlight, when set.
	Message string
}

// CodeFrames returns excerpts of the files the diagnostic is about, with parts
// of them highlighted. Empty when it has none.
func (d DiagnosticInfo) CodeFrames() []CodeFrame {
	count := int(C.parcel_diagnostic_get_code_frame_count(d.diagnostics, d.index))
	frames := make([]CodeFrame, 0, count)
	for frame := 0; frame < count; frame++ {
		var info C.CodeFrameInfo
		info.size = C.sizeof_CodeFrameInfo
		if !C.parcel_diagnostic_get_code_frame(&info, d.diagnostics, d.index, C.uintptr_t(frame)) {
			continue
		}
		codeFrame := CodeFrame{
			FilePath:   takeBufferString(&info.file_path),
			URL:        takeBufferString(&info.url),
			Code:       takeBufferString(&info.code),
			Language:   takeBufferString(&info.language),
			Highlights: make([]CodeHighlight, 0, int(info.highlight_count)),
		}
		for highlight := 0; highlight < int(info.highlight_count); highlight++ {
			var raw C.CodeHighlightInfo
			raw.size = C.sizeof_CodeHighlightInfo
			if !C.parcel_diagnostic_get_code_highlight(&raw, d.diagnostics, d.index, C.uintptr_t(frame), C.uintptr_t(highlight)) {
				continue
			}
			codeFrame.Highlights = append(codeFrame.Highlights, CodeHighlight{
				StartLine:   uint32(raw.start_line),
				StartColumn: uint32(raw.start_column),
				EndLine:     uint32(raw.end_line),
				EndColumn:   uint32(raw.end_column),
				Message:     takeBufferString(&raw.message),
			})
		}
		frames = append(frames, codeFrame)
	}
	return frames
}

// takeBufferString copies a host-filled buffer into a Go string and frees it.
// goString copies n bytes at p into a Go string. Unlike C.GoStringN, whose
// length is a C int, it copies content of any size.
func goString(p unsafe.Pointer, n uintptr) string {
	if p == nil || n == 0 {
		return ""
	}
	return string(unsafe.Slice((*byte)(p), n))
}

// goBytes copies n bytes at p into a Go slice. Unlike C.GoBytes, whose length is
// a C int, it copies content of any size.
func goBytes(p unsafe.Pointer, n uintptr) []byte {
	if p == nil {
		return nil
	}
	return append([]byte(nil), unsafe.Slice((*byte)(p), n)...)
}

func takeBufferString(buf *C.Buffer) string {
	if buf.data == nil {
		return ""
	}
	defer C.parcel_buffer_free(buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len))
}

// ── Options ─────────────────────────────────────────────────────────────────

// Options is the context of the current plugin call: the build's options, and
// what the call may do, such as read files Parcel tracks. Every plugin method
// receives one, valid until the method returns.
type Options struct {
	ptr C.Options
}

// ProjectRoot returns the absolute project root path.
func (o *Options) ProjectRoot() string {
	var buf C.Buffer
	C.parcel_options_get_project_root(&buf, o.ptr)
	if buf.data == nil {
		return ""
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len))
}

// Env looks up key in the build environment map. Returns an empty string and
// false if the key is not set.
func (o *Options) Env(key string) (string, bool) {
	if len(key) == 0 {
		return "", false
	}
	var buf C.Buffer
	ptr := (*C.uint8_t)(unsafe.Pointer(unsafe.StringData(key)))
	C.parcel_options_get_env(&buf, o.ptr, ptr, C.uintptr_t(len(key)))
	if buf.data == nil {
		return "", false
	}
	defer C.parcel_buffer_free(&buf)
	return goString(unsafe.Pointer(buf.data), uintptr(buf.len)), true
}

// BuildMode is the mode a build runs in: BuildModeDevelopment,
// BuildModeProduction, or a custom mode the build was given.
type BuildMode string

const (
	BuildModeDevelopment BuildMode = "development"
	BuildModeProduction  BuildMode = "production"
)

// Mode returns the build mode.
func (o *Options) Mode() BuildMode {
	var buf C.Buffer
	C.parcel_options_get_mode(&buf, o.ptr)
	return BuildMode(takeBufferString(&buf))
}

// DistDir returns the absolute path of the build's dist directory, which an
// entry's target defaults to, and false when it wasn't given one. Targets then
// default to dist in the project root.
func (o *Options) DistDir() (string, bool) {
	var buf C.Buffer
	C.parcel_options_get_dist_dir(&buf, o.ptr)
	if buf.data == nil {
		return "", false
	}
	return takeBufferString(&buf), true
}

// PublicURL returns the build's public URL, which an entry's target defaults to.
func (o *Options) PublicURL() string {
	var buf C.Buffer
	C.parcel_options_get_public_url(&buf, o.ptr)
	return takeBufferString(&buf)
}

// ShouldOptimize reports whether the build optimizes its output, which an entry's
// target defaults to.
func (o *Options) ShouldOptimize() bool {
	return bool(C.parcel_options_get_should_optimize(o.ptr))
}

// HMR reports whether hot module replacement is enabled for the build.
func (o *Options) HMR() bool {
	return bool(C.parcel_options_get_hmr(o.ptr))
}

// LogLevel returns the build's log level. Messages below it are dropped, so a
// plugin can skip formatting them.
func (o *Options) LogLevel() LogLevel {
	return LogLevel(C.parcel_options_get_log_level(o.ptr))
}

// Log sends a message to whatever reporters the build has configured.
//
// Available from every plugin method, not just the reporter ones. The message is
// dropped when the build has no reporters, or when level is below its log level.
func (o *Options) Log(level LogLevel, message string) {
	if len(message) == 0 {
		return
	}
	ptr := (*C.uint8_t)(unsafe.Pointer(unsafe.StringData(message)))
	C.parcel_options_log(o.ptr, C.LogLevel(level), ptr, C.uintptr_t(len(message)))
}

// LogDiagnostic sends a diagnostic to the build's reporters without failing the
// build — how a plugin raises a warning, as opposed to returning it as an error,
// which ends the build.
//
// The log level comes from the diagnostic's own Severity.
func (o *Options) LogDiagnostic(diagnostic *Diagnostic) {
	if diagnostic == nil {
		return
	}
	// Ours to allocate this time: zeroed, with the size this SDK was built with.
	var raw C.DiagnosticOptions
	raw.size = C.sizeof_DiagnosticOptions
	writeDiagnosticWithList(&raw, diagnostic, func() C.Diagnostics {
		return C.parcel_diagnostics_create(o.ptr)
	})
	// The host copies what it needs rather than taking ownership, unlike the
	// diagnostic a plugin returns as an error, so the message
	// writeDiagnosticWithList falls back to, if any, is ours to free.
	defer C.parcel_buffer_free(&raw.message)
	C.parcel_options_log_diagnostic(o.ptr, &raw)
}

// FileKind describes what a path refers to. Zero when it does not exist.
type FileKind uint8

const (
	FileKindFile    FileKind = 1 << 0
	FileKindDir     FileKind = 1 << 1
	FileKindSymlink FileKind = 1 << 2
)

// ReadFile reads the file at the absolute path.
//
// Read files through this rather than the os package: Parcel records the path,
// so a change to the file re-runs the transform that read it, and a file that was
// missing re-runs it when created. Reads by namers, optimizers and linkers re-run
// those for every bundle. Not available to reporters, or while reading or
// packaging custom content. A missing file returns an error matching
// [fs.ErrNotExist].
func (o *Options) ReadFile(path string) ([]byte, error) {
	var buf C.Buffer
	status := C.parcel_fs_read_file(&buf, o.ptr, stringPtr(path), C.uintptr_t(len(path)))
	if err := ioError(status, &buf, path); err != nil {
		return nil, err
	}
	return bufferBytes(&buf), nil
}

// FileKind returns what the absolute path refers to, or zero when it does not
// exist. Tracked like [Options.ReadFile]: a missing path re-runs the transform
// when created, an existing one when deleted.
func (o *Options) FileKind(path string) FileKind {
	return FileKind(C.parcel_fs_get_kind(o.ptr, stringPtr(path), C.uintptr_t(len(path))))
}

// Glob returns the paths matching the absolute glob pattern, such as
// /app/routes/**/*.{js,jsx}, sorted within each directory.
//
// Tracked for the pattern rather than each path: a new file matching it re-runs
// the call that globbed, as does deleting a match. Available where
// [Options.ReadFile] is. Returns an error matching [errors.ErrUnsupported] when
// Parcel is too old to provide it.
func (o *Options) Glob(pattern string) ([]string, error) {
	// Checked, since the call would otherwise look like one that matched nothing.
	if !C.parcel_api_has_fs_glob() {
		return nil, fmt.Errorf("this version of Parcel does not support globbing: %w", errors.ErrUnsupported)
	}
	var buf C.Buffer
	status := C.parcel_fs_glob(&buf, o.ptr, stringPtr(pattern), C.uintptr_t(len(pattern)))
	if err := ioError(status, &buf, pattern); err != nil {
		return nil, err
	}
	// Each path is followed by a NUL byte.
	matches := strings.TrimSuffix(takeBufferString(&buf), "\x00")
	if matches == "" {
		return nil, nil
	}
	return strings.Split(matches, "\x00"), nil
}

// Canonicalize returns the absolute path with every symlink resolved.
func (o *Options) Canonicalize(path string) (string, error) {
	var buf C.Buffer
	status := C.parcel_fs_canonicalize(&buf, o.ptr, stringPtr(path), C.uintptr_t(len(path)))
	if err := ioError(status, &buf, path); err != nil {
		return "", err
	}
	return string(bufferBytes(&buf)), nil
}

// stringPtr returns a pointer to the bytes of s, or nil when it is empty.
func stringPtr(s string) *C.uint8_t {
	if len(s) == 0 {
		return nil
	}
	return (*C.uint8_t)(unsafe.Pointer(unsafe.StringData(s)))
}

// bufferBytes copies a host-filled buffer into Go memory and frees it, leaving
// it empty so it cannot be freed twice.
func bufferBytes(buf *C.Buffer) []byte {
	if buf.data == nil {
		return nil
	}
	defer func() {
		C.parcel_buffer_free(buf)
		*buf = C.Buffer{}
	}()
	return goBytes(unsafe.Pointer(buf.data), uintptr(buf.len))
}

// ioError converts the status of a host file system call, and consumes the
// buffer unless it is PARCEL_IO_OK. On PARCEL_IO_ERROR the buffer holds the
// message. Any other status is one this SDK predates, reported as a generic
// error with whatever message the buffer holds.
func ioError(status C.IoStatus, buf *C.Buffer, path string) error {
	switch status {
	case C.PARCEL_IO_OK:
		return nil
	case C.PARCEL_IO_NOT_FOUND:
		bufferBytes(buf)
		return &fs.PathError{Op: "open", Path: path, Err: fs.ErrNotExist}
	default:
		message := string(bufferBytes(buf))
		if message == "" {
			return &fs.PathError{Op: "open", Path: path, Err: fmt.Errorf("file system error %d", status)}
		}
		return errors.New(message)
	}
}

// EnvironmentFlags is a bitfield of target environment flags.
type EnvironmentFlags uint8

const (
	EnvFlagIsLibrary           EnvironmentFlags = 1 << 0
	EnvFlagShouldOptimize      EnvironmentFlags = 1 << 1
	EnvFlagShouldScopeHoist    EnvironmentFlags = 1 << 2
	EnvFlagModuleTypeExtension EnvironmentFlags = 1 << 3
	// EnvFlagIsIsomorphic is set for browser code that servers run too.
	EnvFlagIsIsomorphic EnvironmentFlags = 1 << 4
)
