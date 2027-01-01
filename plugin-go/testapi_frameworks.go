//go:build parceltest

// The mock host for the tests of entry resolvers, linkers and tags. See
// testapi.go.

package parcel

/*
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#define PARCEL_NO_ENTRY_POINT_PROTOTYPES
#include "plugin.h"

// What the plugin passed to the host below, written out as text during each
// call. Parcel only borrows a plugin's memory until the call returns, so nothing
// here keeps a pointer to it.
static char fw_log[8192];
static size_t fw_log_len;
// How many buffers the host allocated that nothing has freed yet.
static int fw_live_buffers;

static void fw_print(const char *format, ...) {
  va_list args;
  va_start(args, format);
  int len = vsnprintf(fw_log + fw_log_len, sizeof(fw_log) - fw_log_len, format, args);
  va_end(args);
  fw_log_len += len;
  if (fw_log_len >= sizeof(fw_log)) abort();
}

// Unset strings are not printed, so that an empty one that is set is told apart.
static void fw_print_string(const char *name, const uint8_t *data, uintptr_t len) {
  if (data) fw_print(" %s=\"%.*s\"", name, (int)len, (const char *)data);
}

static void fw_reset(void) {
  fw_log_len = 0;
  fw_log[0] = 0;
  fw_live_buffers = 0;
}
static const char *fw_get_log(void) { return fw_log; }
static int fw_get_live_buffers(void) { return fw_live_buffers; }

// Like Parcel's: a buffer of no bytes is NULL, and writing to one that already
// holds something replaces it.
static void fw_buffer_free(struct Buffer *buf) {
  if (buf->data) {
    free(buf->data);
    fw_live_buffers--;
  }
}
static void fw_write(struct Buffer *buf, const uint8_t *data, uintptr_t len, bool is_utf8) {
  if (!data) return;
  fw_buffer_free(buf);
  memset(buf, 0, sizeof(*buf));
  if (len == 0) return;
  buf->data = malloc(len);
  memcpy(buf->data, data, len);
  buf->len = buf->cap = len;
  buf->is_utf8 = is_utf8;
  fw_live_buffers++;
}
static void fw_buffer_write(struct Buffer *buf, const uint8_t *data, uintptr_t len) { fw_write(buf, data, len, false); }
static void fw_buffer_write_utf8(struct Buffer *buf, const uint8_t *data, uintptr_t len) { fw_write(buf, data, len, true); }
static struct Buffer fw_buffer_alloc(const uint8_t *data, uintptr_t len) {
  struct Buffer buf = {0};
  fw_write(&buf, data, len, false);
  return buf;
}
static void fw_give(struct Buffer *buf, const char *text) { fw_write(buf, (const uint8_t *)text, strlen(text), true); }

static void fw_print_target(const struct TargetOptions *target) {
  if (target->size != sizeof(struct TargetOptions)) abort();
  fw_print("{env=%d", target->environment);
  if (target->flags & PARCEL_TARGET_HAS_OUTPUT_FORMAT) fw_print(" format=%d", target->output_format);
  if (target->flags & PARCEL_TARGET_HAS_SOURCE_TYPE) fw_print(" source=%d", target->source_type);
  if (target->flags & PARCEL_TARGET_HAS_SHOULD_OPTIMIZE) fw_print(" optimize=%d", target->should_optimize);
  if (target->flags & PARCEL_TARGET_HAS_INCLUDE_NODE_MODULES) fw_print(" node_modules=%d", target->include_node_modules);
  if (target->is_library) fw_print(" library");
  if (target->is_isomorphic) fw_print(" isomorphic");
  if (target->engines) {
    if (target->engines->size != sizeof(struct Engines)) abort();
    fw_print(" engines=%04x,%04x", target->engines->node, target->engines->safari);
  }
  fw_print_string("dist", target->dist_dir, target->dist_dir_len);
  fw_print_string("url", target->public_url, target->public_url_len);
  if (target->flags & PARCEL_TARGET_HAS_DEFINES) {
    fw_print(" defines[");
    for (uintptr_t i = 0; i < target->defines_len; i++) {
      const struct TargetDefine *define = &target->defines[i];
      fw_print("%.*s:%.*s", (int)define->name_len, define->name, (int)define->value_len, define->value);
    }
    fw_print("]");
  }
  if (target->flags & PARCEL_TARGET_HAS_CONDITIONS) {
    fw_print(" conditions=%x[", target->conditions);
    for (uintptr_t i = 0; i < target->custom_conditions_len; i++) {
      const struct CustomCondition *condition = &target->custom_conditions[i];
      fw_print("%s%.*s", i ? "," : "", (int)condition->name_len, condition->name);
    }
    fw_print("]");
  }
  for (uintptr_t i = 0; i < target->environments_len; i++) {
    fw_print(" ");
    fw_print_target(&target->environments[i]);
  }
  fw_print("}");
}

// The Entries and Outputs handles the host below takes. It rejects paths that
// aren't absolute.
#define FW_ENTRIES 21
#define FW_OUTPUTS 22

static bool fw_entries_add(Entries entries, const struct EntryOptions *entry) {
  if (entries != FW_ENTRIES || entry->size != sizeof(struct EntryOptions)) abort();
  if (!entry->file_path || entry->file_path[0] != '/') return false;
  fw_print("entry");
  fw_print_string("file", entry->file_path, entry->file_path_len);
  fw_print_string("code", entry->code, entry->code_len);
  fw_print_string("to", entry->dist_entry, entry->dist_entry_len);
  fw_print(" ");
  fw_print_target(entry->target);
  fw_print("\n");
  return true;
}

static bool fw_outputs_add(Outputs outputs, const uint8_t *path, uintptr_t path_len, const uint8_t *contents,
                           uintptr_t contents_len) {
  if (outputs != FW_OUTPUTS) abort();
  if (!path || path[0] != '/') return false;
  fw_print("output");
  fw_print_string("path", path, path_len);
  fw_print(" contents=\"%.*s\"\n", (int)contents_len, contents ? (const char *)contents : "");
  return true;
}

static bool fw_asset_add_dependency(Asset asset, const struct DependencyOptions *dep) {
  fw_print("dependency env=%d,%d conditions=%d\n", dep->has_environment, dep->environment,
           (int)dep->custom_conditions_len);
  return true;
}

// The one asset with tags, and its tags.
static uint8_t fw_tags[4][16];
static int fw_tag_count;
#define FW_TAGGED_ASSET 2
static int fw_find_tag(const uint8_t (*tag)[16]) {
  for (int i = 0; i < fw_tag_count; i++) {
    if (!memcmp(fw_tags[i], *tag, 16)) return i;
  }
  return -1;
}
static bool fw_asset_has_tag(AssetRef asset, const uint8_t (*tag)[16]) {
  return asset == FW_TAGGED_ASSET && fw_find_tag(tag) >= 0;
}
static bool fw_assets_with_tag(struct Buffer *buf, BundleGraph graph, const uint8_t (*tag)[16]) {
  const uint8_t index[4] = {FW_TAGGED_ASSET - 1, 0, 0, 0};
  if (fw_find_tag(tag) >= 0) fw_write(buf, index, sizeof(index), false);
  return true;
}
static void fw_asset_add_tag(Asset asset, const uint8_t (*tag)[16]) {
  if (asset == FW_TAGGED_ASSET && fw_find_tag(tag) < 0) memcpy(fw_tags[fw_tag_count++], *tag, 16);
}
static void fw_asset_remove_tag(Asset asset, const uint8_t (*tag)[16]) {
  int i = fw_find_tag(tag);
  if (asset == FW_TAGGED_ASSET && i >= 0) memcpy(fw_tags[i], fw_tags[--fw_tag_count], 16);
}

// Three assets, whose handles are one more than their indices.
static uintptr_t fw_get_asset_count(BundleGraph graph) { return 3; }
static AssetRef fw_get_asset(BundleGraph graph, AssetIndex index) { return index < 3 ? index + 1 : 0; }

// The asset at index n has n used exports, "e0", "e1" and so on, and the bundle at
// index n references the n before it.
static bool fw_used_exports(struct Buffer *buf, BundleGraph graph, AssetIndex asset) {
  if (asset > 9) return false;
  uint8_t names[60];
  uintptr_t len = 0;
  for (AssetIndex i = 0; i < asset; i++) {
    const uint8_t name[6] = {2, 0, 0, 0, 'e', (uint8_t)('0' + i)};
    memcpy(names + len, name, sizeof(name));
    len += sizeof(name);
  }
  fw_write(buf, names, len, false);
  return true;
}
// Dependency n of asset 1 requests "a" from asset 2, where it's "b", if n is 4, and
// "x", which nothing provides.
static bool fw_dependency_symbols(struct Buffer *buf, BundleGraph graph, AssetIndex asset, uintptr_t dependency) {
  if (asset != 1) return false;
  const uint8_t symbols[27] = {1, 0, 0, 0, 'a', 2, 0, 0, 0, 1, 0, 0, 0, 'b',
                               1, 0, 0, 0, 'x', 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0};
  if (dependency == 4) fw_write(buf, symbols, sizeof(symbols), false);
  else fw_write(buf, symbols + 14, sizeof(symbols) - 14, false);
  return true;
}
static bool fw_referenced_bundles(struct Buffer *buf, BundleGraph graph, BundleIndex bundle) {
  if (bundle > 9) return false;
  uint8_t indices[80] = {0};
  for (BundleIndex i = 0; i <= bundle; i++) indices[i * 8] = (uint8_t)(bundle - i);
  fw_write(buf, indices, (bundle + 1) * 8, false);
  return true;
}

// The options handle 1 is of a build given a dist dir, a public URL and to
// optimize, and any other of one that wasn't.
static void fw_get_dist_dir(struct Buffer *buf, Options options) {
  if (options == 1) fw_give(buf, "/out");
}
static void fw_get_public_url(struct Buffer *buf, Options options) { fw_give(buf, options == 1 ? "/static/" : "/"); }
static bool fw_get_should_optimize(Options options) { return options == 1; }

static IoStatus fw_glob(struct Buffer *buf, Options options, const uint8_t *pattern, uintptr_t pattern_len) {
  if (!pattern || pattern[0] != '/') {
    fw_give(buf, "Expected an absolute pattern");
    return PARCEL_IO_ERROR;
  }
  if (pattern_len == 4 && !memcmp(pattern, "/two", 4)) {
    fw_write(buf, (const uint8_t *)"/a b.js\0/c.js\0", 14, true);
  }
  return PARCEL_IO_OK;
}

// Rejects every diagnostic, so the SDK sets the DiagnosticOptions' own message.
static bool fw_diagnostics_push(Diagnostics list, const struct DiagnosticEntryOptions *diagnostic) { return false; }

static void install_framework_api(struct ParcelApi *api) {
  fw_reset();
  fw_tag_count = 0;
  api->buffer_free = fw_buffer_free;
  api->buffer_alloc = fw_buffer_alloc;
  api->buffer_write = fw_buffer_write;
  api->buffer_write_utf8 = fw_buffer_write_utf8;
  api->diagnostics_push = fw_diagnostics_push;
  api->entries_add = fw_entries_add;
  api->outputs_add = fw_outputs_add;
  api->asset_add_dependency = fw_asset_add_dependency;
  api->asset_has_tag = fw_asset_has_tag;
  api->asset_add_tag = fw_asset_add_tag;
  api->asset_remove_tag = fw_asset_remove_tag;
  api->bundle_graph_get_asset_count = fw_get_asset_count;
  api->bundle_graph_get_asset = fw_get_asset;
  api->bundle_graph_get_assets_with_tag = fw_assets_with_tag;
  api->bundle_graph_get_used_exports = fw_used_exports;
  api->bundle_graph_get_dependency_symbols = fw_dependency_symbols;
  api->bundle_graph_get_referenced_bundles = fw_referenced_bundles;
  api->options_get_dist_dir = fw_get_dist_dir;
  api->options_get_public_url = fw_get_public_url;
  api->options_get_should_optimize = fw_get_should_optimize;
  api->fs_glob = fw_glob;
}
*/
import "C"

import "unsafe"

// taggedAsset is the handle of the asset the host below keeps tags for, which is
// at index 1 in its bundle graph.
const taggedAsset = C.FW_TAGGED_ASSET

// frameworkHost reads what the host from [withFrameworkHost] was passed.
type frameworkHost struct{}

// log returns a line for each entry, output and dependency added since the last
// call.
func (frameworkHost) log() string {
	log := C.GoString(C.fw_get_log())
	live := C.fw_get_live_buffers()
	C.fw_reset()
	if live != 0 {
		return log + "leaked buffers"
	}
	return log
}

// withFrameworkHost runs body with parcel_api pointing at a host table that has
// what entry resolvers, linkers and tags need. sizeDelta is as for [hostAPI].
func withFrameworkHost(sizeDelta int, body func(host frameworkHost)) {
	api := hostAPI(sizeDelta, 0)
	defer freeHostAPI(api)
	C.install_framework_api(api)
	previous := C.parcel_api
	C.parcel_api = api
	defer func() { C.parcel_api = previous }()
	body(frameworkHost{})
}

// withDiagnostic calls an entry point with a diagnostic as Parcel allocates one,
// and returns the message the entry point failed with, or "".
func withDiagnostic(call func(diag *C.DiagnosticOptions)) string {
	diag := (*C.DiagnosticOptions)(C.calloc(1, C.sizeof_DiagnosticOptions))
	defer C.free(unsafe.Pointer(diag))
	diag.size = C.sizeof_DiagnosticOptions
	call(diag)
	return string(bufferBytes(&diag.message))
}

// withPath passes path to call as Parcel does, in memory that is overwritten
// once the call returns.
func withPath(path string, call func(path *C.uint8_t, length C.uintptr_t)) {
	raw := C.CString(path)
	call((*C.uint8_t)(unsafe.Pointer(raw)), C.uintptr_t(len(path)))
	C.memset(unsafe.Pointer(raw), 'x', C.size_t(len(path)))
	C.free(unsafe.Pointer(raw))
}

// callResolveEntry calls parcel_plugin_resolve_entry on plugin as Parcel does,
// and returns whether it resolved the path, and its diagnostic's message.
func callResolveEntry(plugin any, path string) (resolved bool, message string) {
	state, free := pluginState(plugin)
	defer free()
	message = withDiagnostic(func(diag *C.DiagnosticOptions) {
		withPath(path, func(path *C.uint8_t, length C.uintptr_t) {
			resolved = bool(parcel_plugin_resolve_entry(path, length, 1, C.FW_ENTRIES, state, diag))
		})
	})
	return resolved, message
}

// callGenerateOutputs calls parcel_plugin_generate_outputs on plugin as Parcel
// does, and returns its diagnostic's message.
func callGenerateOutputs(plugin any, entries []BuiltEntry) string {
	state, free := pluginState(plugin)
	defer free()
	var raw *C.BuiltEntry
	if len(entries) > 0 {
		raw = (*C.BuiltEntry)(C.calloc(C.size_t(len(entries)), C.sizeof_BuiltEntry))
		defer C.free(unsafe.Pointer(raw))
		for i, entry := range unsafe.Slice(raw, len(entries)) {
			path := C.CString(entries[i].Path)
			defer C.free(unsafe.Pointer(path))
			entry.path, entry.path_len = (*C.uint8_t)(unsafe.Pointer(path)), C.uintptr_t(len(entries[i].Path))
			entry.bundle = C.BundleIndex(entries[i].Bundle)
			unsafe.Slice(raw, len(entries))[i] = entry
		}
	}
	return withDiagnostic(func(diag *C.DiagnosticOptions) {
		parcel_plugin_generate_outputs(raw, C.uintptr_t(len(entries)), 1, 1, C.FW_OUTPUTS, state, diag)
	})
}

// linkOutcome is what a linker's entry point wrote.
type linkOutcome struct {
	linked  bool
	code    string
	exports string
	id      string
	message string
}

// withGeneratedModule calls an entry point that generates a module on plugin with a result as
// Parcel allocates one, reads what it wrote, and frees it.
func withGeneratedModule(plugin any, call func(result *C.GeneratedModule, state unsafe.Pointer, diag *C.DiagnosticOptions)) linkOutcome {
	state, free := pluginState(plugin)
	defer free()
	result := (*C.GeneratedModule)(C.calloc(1, C.sizeof_GeneratedModule))
	defer C.free(unsafe.Pointer(result))
	result.size = C.sizeof_GeneratedModule
	var outcome linkOutcome
	outcome.message = withDiagnostic(func(diag *C.DiagnosticOptions) { call(result, state, diag) })
	outcome.linked = bool(result.generated)
	outcome.code = string(bufferBytes(&result.code))
	outcome.exports = string(bufferBytes(&result.exports))
	outcome.id = string(bufferBytes(&result.id))
	return outcome
}

// The sizes of the dependencies Parcel passes linkers, and of ones too small to
// be any version of them.
const (
	linkDependencySize          = C.sizeof_LinkDependency
	generateDependencySize      = C.sizeof_GenerateDependency
	undersizedDependencySize    = 8
	noBundle                    = ^uintptr(0)
	resolveResultWithoutCode    = unsafe.Offsetof(C.ResolveResult{}.code)
	resolveResultWithoutTags    = unsafe.Offsetof(C.ResolveResult{}.tags)
	resolveResultWithoutHasCode = unsafe.Offsetof(C.ResolveResult{}.has_code)
)

// callLink calls parcel_plugin_link for dependency 4 of asset 1, which loads bundle.
func callLink(plugin any, size, bundle uintptr) linkOutcome {
	return withGeneratedModule(plugin, func(result *C.GeneratedModule, state unsafe.Pointer, diag *C.DiagnosticOptions) {
		dependency := (*C.LinkDependency)(C.calloc(1, C.sizeof_LinkDependency))
		defer C.free(unsafe.Pointer(dependency))
		dependency.size = C.uintptr_t(size)
		dependency.importer, dependency.dependency_index = 1, 4
		dependency.bundle = C.BundleIndex(bundle)
		parcel_plugin_link(1, dependency, 1, result, state, diag)
	})
}

// callGenerate calls parcel_plugin_generate for dependency 4 of asset 1.
func callGenerate(plugin any, size uintptr) linkOutcome {
	return withGeneratedModule(plugin, func(result *C.GeneratedModule, state unsafe.Pointer, diag *C.DiagnosticOptions) {
		dependency := (*C.GenerateDependency)(C.calloc(1, C.sizeof_GenerateDependency))
		defer C.free(unsafe.Pointer(dependency))
		dependency.size = C.uintptr_t(size)
		dependency.importer, dependency.dependency_index = 1, 4
		parcel_plugin_generate(1, dependency, 1, result, state, diag)
	})
}

// callLinkEntry calls parcel_plugin_link_entry for bundle.
func callLinkEntry(plugin any, bundle uintptr) linkOutcome {
	return withGeneratedModule(plugin, func(result *C.GeneratedModule, state unsafe.Pointer, diag *C.DiagnosticOptions) {
		parcel_plugin_link_entry(1, C.BundleIndex(bundle), 1, result, state, diag)
	})
}

// writtenResult is a ResolveResult as Parcel reads it.
type writtenResult struct {
	kind                 uint8
	filePath, code, tags string
	load, hasCode        bool
}

// writtenResolveResult writes result into a zeroed ResolveResult of size bytes,
// as a Parcel built with that size allocates it, reads it, and frees it.
func writtenResolveResult(size uintptr, result ResolveResult) (writtenResult, error) {
	raw := (*C.ResolveResult)(C.calloc(1, C.sizeof_ResolveResult))
	defer C.free(unsafe.Pointer(raw))
	raw.size = C.uintptr_t(size)
	err := writeResolveResult(raw, result)
	return writtenResult{
		kind:     uint8(raw.resolution_type),
		filePath: string(bufferBytes(&raw.file_path)),
		code:     string(bufferBytes(&raw.code)),
		tags:     string(bufferBytes(&raw.tags)),
		load:     bool(raw.load),
		hasCode:  bool(raw.has_code),
	}, err
}
