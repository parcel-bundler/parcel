//go:build parceltest

package parcel

import (
	"strings"
	"testing"
)

// Every SDK derives tag IDs the same way, so that plugins can find each other's:
// this is the ID Rust's Tag::of("parcel-plugin", "routes") has, which
// crates/parcel-plugin/src/tag.rs checks is the one Parcel gives JS plugins.
func TestTagIDDerivationMatchesTheOtherSDKs(t *testing.T) {
	if id := TagOf("parcel-plugin", "routes").String(); id != "5d942cd571cbdb2c315d7a3d96e1a6d9" {
		t.Fatalf("tag ID derivation changed: %s", id)
	}
	if TagOf("a", "bc") == TagOf("ab", "c") {
		t.Fatal("two plugins' tags collide")
	}
	if NewTag("a") != TagOf("github.com/parcel-bundler/parcel/plugin-go/v3", "a") {
		t.Fatal("NewTag is not in this module's namespace")
	}
}

func TestAssetTags(t *testing.T) {
	withFrameworkHost(0, func(frameworkHost) {
		asset, a, b := assetWithHandle(taggedAsset), TagOf("p", "a"), TagOf("p", "b")
		asset.AddTag(a)
		if !asset.HasTag(a) || asset.HasTag(b) || !assetRefWithHandle(taggedAsset).HasTag(a) {
			t.Fatal("expected the asset to have only the tag it was given")
		}
		graph := &BundleGraph{}
		if assets := graph.AssetsTagged(a); len(assets) != 1 || assets[0].Index() != 1 {
			t.Fatalf("unexpected tagged assets %v", assets)
		}
		if assets := graph.AssetsTagged(b); len(assets) != 0 {
			t.Fatalf("expected no assets, got %v", assets)
		}
		asset.RemoveTag(a)
		if asset.HasTag(a) {
			t.Fatal("expected the tag to be removed")
		}
	})
}

func TestResolveResultsWithCodeAndTags(t *testing.T) {
	withFrameworkHost(0, func(host frameworkHost) {
		a, b := TagOf("p", "a"), TagOf("p", "b")
		for _, test := range []struct {
			what     string
			result   ResolveResult
			expected writtenResult
		}{
			{"generated", Generated(), writtenResult{kind: 4}},
			{"code", Resolved("/a.js", "").WithCode("a"), writtenResult{kind: 1, filePath: "/a.js", code: "a"}},
			{"code replaces load", Virtual("/a.js", "").WithCode("a"), writtenResult{kind: 1, filePath: "/a.js", code: "a"}},
			{"each tag once", Virtual("/a.js", "").WithTag(a).WithTag(b).WithTag(a),
				writtenResult{kind: 1, filePath: "/a.js", tags: string(a.id[:]) + string(b.id[:]), load: true}},
			// Only a file has either.
			{"external", External().WithTag(a).WithCode("a"), writtenResult{kind: 2}},
			{"excluded", Excluded(), writtenResult{kind: 3}},
			{"empty code", Resolved("/a.js", "").WithCode(""), writtenResult{kind: 1, filePath: "/a.js", hasCode: true}},
			{"none", ResolveResult{}.WithTag(a), writtenResult{}},
		} {
			if got, err := writtenResolveResult(resolveResultSize, test.result); err != nil || got != test.expected {
				t.Errorf("%s: expected %+v, got %+v, %v", test.what, test.expected, got, err)
			}
		}

		// Failing leaves nothing written.
		for _, test := range []struct {
			size     uintptr
			result   ResolveResult
			expected string
		}{
			{resolveResultWithoutCode, Resolved("/a.js", "").WithCode("a"), "generate code"},
			{resolveResultWithoutTags, Resolved("/a.js", "").WithTag(a), "tag assets"},
			{resolveResultWithoutHasCode, Resolved("/a.js", "").WithCode(""), "empty code"},
		} {
			got, err := writtenResolveResult(test.size, test.result)
			if err == nil || !strings.Contains(err.Error(), test.expected) || got != (writtenResult{}) {
				t.Errorf("expected only an error with %q, got %+v, %v", test.expected, got, err)
			}
		}
		if log := host.log(); log != "" {
			t.Error(log)
		}
	})

	if result := Resolved("/a.js", "").WithTag(TagOf("p", "a")); !result.HasTag(TagOf("p", "a")) || result.HasTag(TagOf("p", "b")) {
		t.Error("expected the result to have only the tag it was given")
	}
	if code, ok := Resolved("/a.js", "").WithCode("a").Code(); !ok || code != "a" {
		t.Errorf("unexpected code %q, %v", code, ok)
	}
}
