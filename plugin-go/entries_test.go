//go:build parceltest

package parcel

import (
	"errors"
	"strings"
	"testing"
)

// entryResolver answers with the functions it holds.
type entryResolver struct {
	resolve func(path string, options *Options) ([]EntryOptions, error)
}

func (r *entryResolver) ResolveEntry(path string, options *Options) ([]EntryOptions, error) {
	return r.resolve(path, options)
}

type outputGenerator struct {
	entryResolver
	generate func(path string, graph *BundleGraph, options *Options) ([]OutputFile, error)
}

func (g *outputGenerator) GenerateOutputs(path string, graph *BundleGraph, options *Options) ([]OutputFile, error) {
	return g.generate(path, graph, options)
}

// resolvesTo returns an entry resolver that resolves any path to entries.
func resolvesTo(entries ...EntryOptions) *entryResolver {
	return &entryResolver{func(string, *Options) ([]EntryOptions, error) { return entries, nil }}
}

// heap returns s in memory the Go heap holds, as opposed to a constant, where
// cgo would panic on an unpinned pointer to it inside a struct passed to C.
func heap(s string) string { return strings.Clone(s) }

func TestResolveEntryPassesEverythingAnEntrySets(t *testing.T) {
	withFrameworkHost(0, func(host frameworkHost) {
		for _, test := range []struct {
			what     string
			entry    EntryOptions
			expected string
		}{
			{"defaults", EntryOptions{FilePath: heap("/a.js")}, `file="/a.js" {env=0}`},
			// An empty string, zero or empty list that is set is not left out.
			{"empty settings", EntryOptions{
				FilePath: "/a.js",
				Code:     Ptr(""),
				Target: TargetOptions{
					OutputFormat:       Ptr(OutputFormatGlobal),
					SourceType:         Ptr(SourceTypeModule),
					Engines:            &Engines{},
					PublicURL:          Ptr(""),
					IncludeNodeModules: Ptr(false),
					ShouldOptimize:     Ptr(false),
					Defines:            map[string]string{},
					CustomConditions:   []string{},
				},
			}, `file="/a.js" code="" {env=0 format=0 source=0 optimize=0 node_modules=0 engines=0000,0000 url="" defines[] conditions=0[]}`},
			{"every setting", EntryOptions{
				FilePath:  heap("/server.js"),
				Code:      Ptr(heap("server()")),
				DistEntry: heap("/dist/server.mjs"),
				Target: TargetOptions{
					Environment:        EnvironmentNode,
					OutputFormat:       Ptr(OutputFormatESModule),
					SourceType:         Ptr(SourceTypeScript),
					Engines:            &Engines{Node: Version{18, 2}, Browsers: Browsers{Safari: Version{15, 4}}},
					DistDir:            heap("/dist"),
					PublicURL:          Ptr(heap("/static/")),
					IncludeNodeModules: Ptr(true),
					ShouldOptimize:     Ptr(true),
					Defines:            map[string]string{heap("__DEV__"): heap("false")},
					Conditions:         ExportsConditionReactServer,
					CustomConditions:   []string{heap("a"), heap("b")},
					IsLibrary:          true,
					Environments: []TargetOptions{
						{PublicURL: Ptr(heap("/client/"))},
						{Environment: EnvironmentReactServer, Defines: map[string]string{heap("X"): heap("1")}},
					},
				},
			}, `file="/server.js" code="server()" to="/dist/server.mjs" {env=4 format=2 source=1 optimize=1 node_modules=1 library engines=1202,0f04 dist="/dist" url="/static/" defines[__DEV__:false] conditions=10000[a,b] {env=0 url="/client/"} {env=8 defines[X:1]}}`},
		} {
			resolved, message := callResolveEntry(resolvesTo(test.entry), "/project")
			if !resolved || message != "" {
				t.Errorf("%s: expected the entry to be resolved, got %v, %q", test.what, resolved, message)
			}
			if got := host.log(); got != "entry "+test.expected+"\n" {
				t.Errorf("%s: expected\n%s, got\n%s", test.what, test.expected, got)
			}
		}
	})
}

func TestResolveEntryReceivesThePathAndMayLeaveIt(t *testing.T) {
	withFrameworkHost(0, func(host frameworkHost) {
		// Parcel only lends the path, so this must be a copy to outlive the call.
		var received string
		plugin := &entryResolver{func(path string, options *Options) ([]EntryOptions, error) {
			received = path
			if dist, _ := options.DistDir(); dist != "/out" {
				t.Errorf("expected the call's options, got the dist dir %q", dist)
			}
			return nil, nil
		}}
		if resolved, message := callResolveEntry(plugin, "/project"); resolved || message != "" {
			t.Errorf("expected nil to leave the path, got %v, %q", resolved, message)
		}
		if received != "/project" {
			t.Errorf("unexpected path %q", received)
		}
		if resolved, message := callResolveEntry(resolvesTo([]EntryOptions{}...), "/project"); !resolved || message != "" {
			t.Errorf("expected an empty slice to resolve to no entries, got %v, %q", resolved, message)
		}
	})
}

func TestResolveEntryFailures(t *testing.T) {
	withFrameworkHost(0, func(host frameworkHost) {
		nested := TargetOptions{Environments: []TargetOptions{{Environment: EnvironmentNode, Environments: []TargetOptions{{}}}}}
		for _, test := range []struct {
			plugin   any
			expected string
		}{
			{&entryResolver{func(string, *Options) ([]EntryOptions, error) {
				return []EntryOptions{{FilePath: "/a.js"}}, errors.New("no project")
			}}, "no project"},
			{&panickingPlugin{}, "plugin panicked in resolve_entry: resolve entry panic"},
			// Rejected by Parcel.
			{resolvesTo(EntryOptions{FilePath: "a.js"}), "Parcel could not add the entry a.js"},
			{resolvesTo(EntryOptions{}), "Parcel could not add the entry"},
			{resolvesTo(EntryOptions{FilePath: "/a.js", Target: nested}), "can't configure environments of its own"},
			{onlyTransformer{}, "plugin does not implement ResolveEntry"},
		} {
			resolved, message := callResolveEntry(test.plugin, "/project")
			if resolved || !strings.Contains(message, test.expected) {
				t.Errorf("expected a failure with %q, got %v, %q", test.expected, resolved, message)
			}
			if log := host.log(); log != "" {
				t.Errorf("%s: unexpected calls %s", test.expected, log)
			}
		}
	})
}

func TestGenerateOutputs(t *testing.T) {
	withFrameworkHost(0, func(host frameworkHost) {
		generates := func(outputs []OutputFile, err error) *outputGenerator {
			return &outputGenerator{generate: func(path string, graph *BundleGraph, _ *Options) ([]OutputFile, error) {
				if path != "/project" || graph.AssetCount() != 3 {
					t.Errorf("unexpected arguments %q, %d assets", path, graph.AssetCount())
				}
				return outputs, err
			}}
		}

		message := callGenerateOutputs(generates([]OutputFile{
			{Path: heap("/dist/a.json"), Contents: StringContent(heap("{}"))},
			{Path: heap("/dist/b.bin"), Contents: BytesContent(heap("bytes"))},
			{Path: heap("/dist/empty"), Contents: BytesContent(nil)},
		}, nil), "/project")
		expected := "output path=\"/dist/a.json\" contents=\"{}\"\n" +
			"output path=\"/dist/b.bin\" contents=\"bytes\"\n" +
			"output path=\"/dist/empty\" contents=\"\"\n"
		if log := host.log(); message != "" || log != expected {
			t.Errorf("expected\n%sgot %q\n%s", expected, message, log)
		}

		for _, test := range []struct {
			plugin   any
			expected string
		}{
			{generates([]OutputFile{{Path: "/a", Contents: StringContent("a")}}, errors.New("no platform")), "no platform"},
			{&panickingPlugin{}, "plugin panicked in generate_outputs: generate outputs panic"},
			{generates([]OutputFile{{Path: "a", Contents: StringContent("a")}}, nil), "its path must be absolute"},
			{generates([]OutputFile{{Path: "/a"}}, nil), "it has no contents"},
			{generates([]OutputFile{{Path: "/a", Contents: StringContent("\xff")}}, nil), "invalid UTF-8"},
			{onlyTransformer{}, "plugin does not implement ResolveEntry"},
		} {
			message := callGenerateOutputs(test.plugin, "/project")
			if log := host.log(); log != "" || !strings.Contains(message, test.expected) {
				t.Errorf("expected a failure with %q, got %q\n%s", test.expected, message, log)
			}
		}

		// Parcel calls every entry resolver, and one that generates nothing is fine.
		if message := callGenerateOutputs(resolvesTo(), "/project"); message != "" {
			t.Errorf("unexpected failure %q", message)
		}
	})
}

func TestOptionsTargetDefaults(t *testing.T) {
	withFrameworkHost(0, func(host frameworkHost) {
		given, defaults := optionsWithHandle(1), optionsWithHandle(2)
		if dist, ok := given.DistDir(); !ok || dist != "/out" {
			t.Errorf("unexpected dist dir %q, %v", dist, ok)
		}
		if dist, ok := defaults.DistDir(); ok || dist != "" {
			t.Errorf("expected no dist dir, got %q", dist)
		}
		if given.PublicURL() != "/static/" || defaults.PublicURL() != "/" {
			t.Errorf("unexpected public URLs %q, %q", given.PublicURL(), defaults.PublicURL())
		}
		if !given.ShouldOptimize() || defaults.ShouldOptimize() {
			t.Error("expected only the first to optimize")
		}
		if log := host.log(); log != "" {
			t.Error(log)
		}
	})
}

func TestGlob(t *testing.T) {
	withFrameworkHost(0, func(host frameworkHost) {
		options := optionsWithHandle(1)
		if paths, err := options.Glob("/two"); err != nil || strings.Join(paths, "|") != "/a b.js|/c.js" {
			t.Errorf("unexpected paths %q, %v", paths, err)
		}
		if paths, err := options.Glob("/none"); err != nil || len(paths) != 0 {
			t.Errorf("expected no paths, got %q, %v", paths, err)
		}
		if _, err := options.Glob("relative"); err == nil || err.Error() != "Expected an absolute pattern" {
			t.Errorf("expected Parcel's error, got %v", err)
		}
		if log := host.log(); log != "" {
			t.Error(log)
		}
	})
	// A Parcel that predates it, whose wrapper succeeds with nothing.
	withFrameworkHost(firstLayoutDelta(), func(frameworkHost) {
		if _, err := optionsWithHandle(1).Glob("/two"); !errors.Is(err, errors.ErrUnsupported) {
			t.Errorf("expected an unsupported error, got %v", err)
		}
	})
}

func TestDependencyEnvironment(t *testing.T) {
	withFrameworkHost(0, func(host frameworkHost) {
		// Browser is both an environment and the zero value.
		for _, dep := range []DependencyOptions{
			{Specifier: heap("./a")},
			{Specifier: heap("./a"), Environment: Ptr(EnvironmentBrowser)},
			{Specifier: heap("./a"), Environment: Ptr(EnvironmentNode), CustomConditions: []string{heap("x")}},
		} {
			if err := assetWithHandle(1).AddDependency(dep); err != nil {
				t.Fatal(err)
			}
		}
		expected := "dependency env=0,0 conditions=0\ndependency env=1,0 conditions=0\ndependency env=1,4 conditions=1\n"
		if log := host.log(); log != expected {
			t.Errorf("expected\n%sgot\n%s", expected, log)
		}
	})
}
