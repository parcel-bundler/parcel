//go:build parceltest

package parcel

import (
	"errors"
	"fmt"
	"slices"
	"strings"
	"testing"
)

type linker func(*LinkDependency) (*GeneratedModule, error)

func (l linker) Link(_ *BundleGraph, dependency *LinkDependency, _ *Options) (*GeneratedModule, error) {
	return l(dependency)
}

type generator func(*GenerateDependency) (*GeneratedModule, error)

func (generator) Resolve(*Dependency, string, string, *Options) (ResolveResult, error) {
	return Generated(), nil
}

func (g generator) Generate(_ *BundleGraph, dependency *GenerateDependency, _ *Options) (*GeneratedModule, error) {
	return g(dependency)
}

type entryLinker func(BundleIndex) (*GeneratedModule, error)

func (l entryLinker) LinkEntry(_ *BundleGraph, bundle BundleIndex, _ *Options) (*GeneratedModule, error) {
	return l(bundle)
}

// module returns the result of a linker that generates code with an ID.
func module(code, id string) *GeneratedModule {
	var linked GeneratedCode
	linked.WriteString(code)
	return &GeneratedModule{Code: &linked, ID: id}
}

// text is the encoded part for a short run of text.
func text(s string) string { return "\x00" + string(rune(len(s))) + "\x00\x00\x00" + s }

func TestLinkersGenerateModules(t *testing.T) {
	withFrameworkHost(0, func(host frameworkHost) {
		for _, test := range []struct {
			what     string
			outcome  linkOutcome
			expected linkOutcome
		}{
			{"Link", callLink(linker(func(d *LinkDependency) (*GeneratedModule, error) {
				if *d != (LinkDependency{Importer: 1, DependencyIndex: 4, Bundle: 3}) {
					t.Errorf("unexpected dependency %+v", *d)
				}
				return module("a", "id"), nil
			}), linkDependencySize, 3), linkOutcome{linked: true, code: text("a"), id: "id"}},
			{"Link in the same bundle", callLink(linker(func(d *LinkDependency) (*GeneratedModule, error) {
				if d.Bundle != InvalidBundleIndex {
					t.Errorf("unexpected bundle %d", d.Bundle)
				}
				return module("a", ""), nil
			}), linkDependencySize, noBundle), linkOutcome{linked: true, code: text("a")}},
			{"Generate", callGenerate(generator(func(d *GenerateDependency) (*GeneratedModule, error) {
				if *d != (GenerateDependency{Importer: 1, DependencyIndex: 4}) {
					t.Errorf("unexpected dependency %+v", *d)
				}
				return module("b", "id"), nil
			}), generateDependencySize), linkOutcome{linked: true, code: text("b"), id: "id"}},
			{"LinkEntry", callLinkEntry(entryLinker(func(bundle BundleIndex) (*GeneratedModule, error) {
				return module(fmt.Sprint(bundle), ""), nil
			}), 7), linkOutcome{linked: true, code: text("7")}},

			// Sorted by name.
			{"exports", callLink(linker(func(*LinkDependency) (*GeneratedModule, error) {
				var a, b GeneratedCode
				a.WriteImportSymbol(2, "x")
				b.WriteString("1")
				return &GeneratedModule{Exports: map[string]*GeneratedCode{"b": &b, "a": &a}}, nil
			}), linkDependencySize, 3), linkOutcome{linked: true, exports: "\x01\x00\x00\x00a\x0a\x00\x00\x00" +
				"\x08\x02\x00\x00\x00\x01\x00\x00\x00x" + "\x01\x00\x00\x00b\x06\x00\x00\x00" + text("1")}},

			// An empty module is a module.
			{"an empty module", callLink(linker(func(*LinkDependency) (*GeneratedModule, error) {
				return &GeneratedModule{}, nil
			}), linkDependencySize, 3), linkOutcome{linked: true}},

			// Left to the next linker.
			{"nil from Link", callLink(linker(func(*LinkDependency) (*GeneratedModule, error) { return nil, nil }), linkDependencySize, 3), linkOutcome{}},
			{"nil from Generate", callGenerate(generator(func(*GenerateDependency) (*GeneratedModule, error) { return nil, nil }), generateDependencySize), linkOutcome{}},
			{"nil from LinkEntry", callLinkEntry(entryLinker(func(BundleIndex) (*GeneratedModule, error) { return nil, nil }), 0), linkOutcome{}},

			// Parcel calls every linker for each kind of module, so one that doesn't
			// generate a kind is skipped.
			{"Link on an entry linker", callLink(entryLinker(nil), linkDependencySize, 3), linkOutcome{}},
			{"Generate on a linker", callGenerate(linker(nil), generateDependencySize), linkOutcome{message: "plugin does not implement Generate, so it cannot be used in that role"}},
			{"LinkEntry on a linker", callLinkEntry(linker(nil), 0), linkOutcome{}},

			// Too small to be any version of the struct, so nothing in it can be read.
			{"an undersized LinkDependency", callLink(linker(nil), undersizedDependencySize, 3), linkOutcome{}},
			{"an undersized GenerateDependency", callGenerate(generator(nil), undersizedDependencySize), linkOutcome{}},
		} {
			if test.outcome != test.expected {
				t.Errorf("%s: expected %+v, got %+v", test.what, test.expected, test.outcome)
			}
		}
		if log := host.log(); log != "" {
			t.Error(log)
		}
	})
}

// A failed call reports its error, and links nothing, even alongside a module.
func TestLinkerFailures(t *testing.T) {
	withFrameworkHost(0, func(host frameworkHost) {
		failed := errors.New("no link")
		for _, test := range []struct {
			what     string
			outcome  linkOutcome
			expected string
		}{
			{"Link", callLink(linker(func(*LinkDependency) (*GeneratedModule, error) { return module("a", "b"), failed }), linkDependencySize, 3), "no link"},
			{"Generate", callGenerate(generator(func(*GenerateDependency) (*GeneratedModule, error) { return module("a", "b"), failed }), generateDependencySize), "no link"},
			{"LinkEntry", callLinkEntry(entryLinker(func(BundleIndex) (*GeneratedModule, error) { return module("a", "b"), failed }), 0), "no link"},
			{"a panic in Link", callLink(&panickingPlugin{}, linkDependencySize, 3), "plugin panicked in link: link panic"},
			{"a panic in Generate", callGenerate(&panickingPlugin{}, generateDependencySize), "plugin panicked in generate: generate panic"},
			{"a panic in LinkEntry", callLinkEntry(&panickingPlugin{}, 0), "plugin panicked in link_entry: link entry panic"},
			{"Link on no linker", callLink(onlyTransformer{}, linkDependencySize, 3), "cannot be used as a linker"},
			{"Generate on no linker", callGenerate(onlyTransformer{}, generateDependencySize), "does not implement Generate"},
			{"LinkEntry on no linker", callLinkEntry(onlyTransformer{}, 0), "cannot be used as a linker"},
		} {
			message := test.outcome.message
			test.outcome.message = ""
			if !strings.Contains(message, test.expected) || test.outcome != (linkOutcome{}) {
				t.Errorf("%s: expected only %q, got %q and %+v", test.what, test.expected, message, test.outcome)
			}
		}
		if log := host.log(); log != "" {
			t.Error(log)
		}
	})
}

// Every new role is one a factory may return on its own.
func TestLinkersAndEntryResolversAreRoles(t *testing.T) {
	for _, plugin := range []any{linker(nil), entryLinker(nil), &entryResolver{}} {
		if !hasRole(plugin) {
			t.Errorf("%T has no role", plugin)
		}
	}
}

func TestGeneratedCodeEncodesParts(t *testing.T) {
	var quoted GeneratedCode
	quoted.WriteString("<")
	quoted.WriteBundleURL(2)
	quoted.WriteString(">")

	var code GeneratedCode
	code.WriteString("a")
	fmt.Fprintf(&code, "=%d", 1)
	code.WriteRequire(0x01020304)
	code.WriteAssetID(5)
	code.WriteImportSymbol(3, "né")
	code.WriteBundleName(0x0102030405)
	code.WriteImportMap(1, 2)
	code.WriteImportMap()
	code.WriteQuoted(&quoted)
	code.WriteCode(&quoted)
	code.WriteString("!")

	url := "\x04\x02\x00\x00\x00\x00\x00\x00\x00"
	expected := text("a=1") +
		"\x01\x04\x03\x02\x01" +
		"\x02\x05\x00\x00\x00" +
		"\x08\x03\x00\x00\x00\x03\x00\x00\x00né" +
		"\x03\x05\x04\x03\x02\x01\x00\x00\x00" +
		"\x05\x02\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x02\x00\x00\x00\x00\x00\x00\x00" +
		"\x05\x00\x00\x00\x00" +
		"\x06" + text("<") + url + text(">") + "\x07" +
		text("<") + url + text(">!")
	if got := string(code.bytes()); got != expected {
		t.Errorf("expected\n%q, got\n%q", expected, got)
	}
	// Neither encoding nor being written to other code changes it.
	if got := string(quoted.bytes()); got != text("<")+url+text(">") {
		t.Errorf("unexpected code %q", got)
	}

	var self GeneratedCode
	self.WriteString("s")
	self.WriteQuoted(&self)
	self.WriteCode(&self)
	once := text("s") + "\x06" + text("s") + "\x07"
	if got := string(self.bytes()); got != once+once {
		t.Errorf("expected code written to itself to be doubled, got %q", got)
	}
}

func TestLongTextIsSplitBetweenCharacters(t *testing.T) {
	for _, test := range []struct {
		text  string
		limit uint32
		want  int
	}{
		{"abcdef", 4, 4},
		{"abcédef", 4, 3},
		{"ab🙂def", 5, 2},
		// Not UTF-8, which Parcel rejects wherever it's split.
		{"\x80\x80\x80\x80\x80\x80\x80\x80", 6, 6},
	} {
		if got := splitText([]byte(test.text), test.limit); got != test.want {
			t.Errorf("%q: expected %d, got %d", test.text, test.want, got)
		}
	}
}

func TestBundleGraphQueries(t *testing.T) {
	withFrameworkHost(0, func(host frameworkHost) {
		graph := &BundleGraph{}
		if exports := graph.UsedExports(2); strings.Join(exports, ",") != "e0,e1" {
			t.Errorf("unexpected exports %q", exports)
		}
		if exports := graph.UsedExports(0); len(exports) != 0 {
			t.Errorf("expected no exports, got %q", exports)
		}
		if symbols := graph.DependencySymbols(1, 4); !slices.Equal(symbols, []DependencySymbol{
			{Name: "a", Asset: 2, ExportName: "b"},
			{Name: "x", Asset: InvalidAssetIndex},
		}) {
			t.Errorf("unexpected symbols %+v", symbols)
		}
		if symbols := graph.DependencySymbols(9, 0); len(symbols) != 0 {
			t.Errorf("expected no symbols, got %+v", symbols)
		}
		if bundles := graph.ReferencedBundles(2); fmt.Sprint(bundles) != "[2 1 0]" {
			t.Errorf("unexpected bundles %v", bundles)
		}
		if log := host.log(); log != "" {
			t.Error(log)
		}
	})
}
