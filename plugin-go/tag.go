package parcel

/*
#define PARCEL_NO_ENTRY_POINT_PROTOTYPES
#include "plugin.h"
*/
import "C"

import (
	"crypto/sha256"
	"encoding/binary"
	"encoding/hex"
	"unsafe"
)

// Tag is a marker a plugin puts on assets for plugins to find them by later. A
// transformer tags an asset with [Asset.AddTag], and a linker finds the assets
// that have it with [BundleGraph.AssetsTagged], or checks one with
// [AssetRef.HasTag]. A resolver tags the module it resolves to with
// [ResolveResult.WithTag].
//
// A tag is an ID hashed from the name of the package of the plugin that sets it
// and the tag's name, so two plugins' tags never collide, whatever they're
// named. Declare one for your own plugin with [NewTag], and name another
// plugin's with [TagOf]:
//
//	// Modules that register server functions.
//	var serverFunctions = parcel.NewTag("server-functions")
//
//	// Modules another plugin found routes in.
//	var route = parcel.TagOf("some-router-plugin", "route")
//
// To keep data on an asset for your own packager, use [AssetContent] instead.
type Tag struct {
	id [16]byte
}

// NewTag returns this plugin's tag name, in the namespace of the path of the
// module the plugin was built from.
func NewTag(name string) Tag {
	return TagOf(contentNamespace(), name)
}

// TagOf returns the tag name of the package owner: a Go plugin's module path, a
// Rust plugin's crate name, or a JS plugin's package name.
func TagOf(owner, name string) Tag {
	// Every SDK, and Parcel for JS plugins, derives IDs this way.
	sum := sha256.Sum256([]byte("parcel.tag.v1\x00" + owner + "\x00" + name))
	var tag Tag
	copy(tag.id[:], sum[:16])
	return tag
}

// ID returns the tag's ID, as Parcel identifies it.
func (t Tag) ID() [16]byte { return t.id }

// String formats the tag's ID as hexadecimal.
func (t Tag) String() string { return hex.EncodeToString(t.id[:]) }

func (t *Tag) raw() *[16]C.uint8_t {
	return (*[16]C.uint8_t)(unsafe.Pointer(&t.id))
}

// AddTag tags the asset with tag, for plugins to find it by later, e.g. a linker
// finding the assets this transformer tagged. See [Tag].
func (a *Asset) AddTag(tag Tag) {
	C.parcel_asset_add_tag(a.ptr, tag.raw())
}

// RemoveTag removes tag from the asset.
func (a *Asset) RemoveTag(tag Tag) {
	C.parcel_asset_remove_tag(a.ptr, tag.raw())
}

// HasTag reports whether the asset has tag.
func (a *Asset) HasTag(tag Tag) bool {
	return bool(C.parcel_asset_has_tag(a.ptr, tag.raw()))
}

// HasTag reports whether the asset has tag.
func (a *AssetRef) HasTag(tag Tag) bool {
	return bool(C.parcel_asset_has_tag(a.ptr, tag.raw()))
}

// AssetsTagged returns the bundled assets that have tag, in index order, e.g. those a
// transformer marked for a linker to find. See [Tag].
func (g *BundleGraph) AssetsTagged(tag Tag) []*AssetRef {
	var buf C.Buffer
	if !C.parcel_bundle_graph_get_assets_with_tag(&buf, g.ptr, tag.raw()) {
		return nil
	}
	indices := bufferBytes(&buf)
	assets := make([]*AssetRef, 0, len(indices)/4)
	for ; len(indices) >= 4; indices = indices[4:] {
		if asset, ok := g.Asset(AssetIndex(binary.LittleEndian.Uint32(indices))); ok {
			assets = append(assets, asset)
		}
	}
	return assets
}
