//go:build parceltest

package parcel

import (
	"errors"
	"fmt"
	"strings"
	"testing"
	"unsafe"
)

func TestAddDependencySetsSizeAndReportsRejection(t *testing.T) {
	withSizedStructHost(func(host sizedHost) {
		// Built at runtime so it lives on the Go heap, where cgo would panic on
		// an unpinned pointer inside the struct passed to C.
		specifier := strings.Repeat("./dep", 2) + ".js"

		if err := assetWithHandle(1).AddDependency(DependencyOptions{Specifier: specifier}); err != nil {
			t.Fatalf("accepted dependency returned %v", err)
		}
		if host.dependencySize() != dependencyOptionsSize {
			t.Fatalf("expected DependencyOptions.size %d, got %d", dependencyOptionsSize, host.dependencySize())
		}
		if host.specifier() != specifier {
			t.Fatalf("expected specifier %q, got %q", specifier, host.specifier())
		}

		err := assetWithHandle(0).AddDependency(DependencyOptions{Specifier: specifier})
		if err == nil || !strings.Contains(err.Error(), `"./dep./dep.js"`) {
			t.Fatalf("expected a rejection naming the specifier, got %v", err)
		}
	})
}

func TestResolveSetsSizesAndRejectsUnknownKinds(t *testing.T) {
	withSizedStructHost(func(host sizedHost) {
		for _, test := range []struct {
			kind  uint64
			ok    bool
			check func(ResolveResult) bool
		}{
			{0, true, func(r ResolveResult) bool {
				_, file := r.FilePath()
				return !file && !r.IsExternal() && !r.IsExcluded()
			}},
			{1, true, func(r ResolveResult) bool { path, file := r.FilePath(); return file && path == "/a.js" }},
			{2, true, ResolveResult.IsExternal},
			{3, true, ResolveResult.IsExcluded},
			{4, true, ResolveResult.IsGenerated},
			// A kind of resolution a newer Parcel added.
			{200, false, nil},
		} {
			result, err := assetWithHandle(test.kind).Resolve(DependencyOptions{Specifier: "./a"}, "")
			if (err == nil) != test.ok {
				t.Fatalf("resolution type %d: expected ok=%v, got %v", test.kind, test.ok, err)
			}
			if test.check != nil && !test.check(result) {
				t.Fatalf("resolution type %d: unexpected result %+v", test.kind, result)
			}
			if host.resolveResultSize() != resolveResultSize || host.dependencySize() != dependencyOptionsSize {
				t.Fatalf("expected sizes %d/%d, got %d/%d", resolveResultSize, dependencyOptionsSize, host.resolveResultSize(), host.dependencySize())
			}
		}
	})
}

func TestDependencyResolutionMapsUnknownTypesToInvalid(t *testing.T) {
	withSizedStructHost(func(host sizedHost) {
		graph := &BundleGraph{}
		for ty := BundleGraphResolutionNone; ty <= BundleGraphResolutionGenerated; ty++ {
			resolution := graph.DependencyResolution(AssetIndex(ty), 0)
			if resolution.Type != ty || resolution.Asset != 5 || resolution.Bundle != 6 {
				t.Fatalf("type %d: unexpected resolution %+v", ty, resolution)
			}
		}
		if host.resolutionSize() != resolutionSize {
			t.Fatalf("expected BundleGraphDependencyResolution.size %d, got %d", resolutionSize, host.resolutionSize())
		}

		for _, ty := range []AssetIndex{0, 200} {
			resolution := graph.DependencyResolution(ty, 0)
			if resolution.Type != BundleGraphResolutionInvalid || resolution.Asset != InvalidAssetIndex {
				t.Fatalf("type %d: expected an invalid resolution, got %+v", ty, resolution)
			}
		}
	})
}

func TestResolvedDependenciesWalksTheCursor(t *testing.T) {
	withSizedStructHost(func(host sizedHost) {
		graph := &BundleGraph{}
		// The module targets Go 1.21, before range-over-func, so these call the
		// iterator directly.
		collect := func(asset AssetIndex, limit int) [][2]int {
			var pairs [][2]int
			graph.ResolvedDependencies(asset)(func(dependencyIndex int, asset AssetIndex) bool {
				pairs = append(pairs, [2]int{dependencyIndex, int(asset)})
				return len(pairs) < limit
			})
			return pairs
		}

		if pairs := collect(3, 10); fmt.Sprint(pairs) != "[[0 10] [1 11] [2 12]]" {
			t.Fatalf("unexpected dependencies %v", pairs)
		}
		if host.resolvedDependencySize() != resolvedDependencySize {
			t.Fatalf("expected ResolvedDependency.size %d, got %d", resolvedDependencySize, host.resolvedDependencySize())
		}
		// Stopping early, and iterating again from the start.
		if pairs := collect(3, 1); fmt.Sprint(pairs) != "[[0 10]]" {
			t.Fatalf("expected to stop after one dependency, got %v", pairs)
		}
		if pairs := collect(0, 10); len(pairs) != 0 {
			t.Fatalf("expected no dependencies, got %v", pairs)
		}
	})
}

func TestLogDiagnosticSetsSizes(t *testing.T) {
	withSizedStructHost(func(host sizedHost) {
		(&Options{}).LogDiagnostic(&Diagnostic{
			Message:    "careful",
			CodeFrames: []CodeFrame{{FilePath: "/a.js", Highlights: []CodeHighlight{{StartLine: 1}}}},
			Hints:      []string{"a hint"},
		})
		sizes := map[string][2]uintptr{
			"DiagnosticOptions":      {host.diagnosticSize(), diagnosticSize},
			"DiagnosticEntryOptions": {host.entrySize(), entrySize},
			"CodeFrameOptions":       {host.frameSize(), frameSize},
			"CodeHighlightOptions":   {host.highlightSize(), highlightSize},
		}
		for name, size := range sizes {
			if size[0] != size[1] {
				t.Fatalf("expected %s.size %d, got %d", name, size[1], size[0])
			}
		}
	})
}

func TestWriteDiagnosticLeavesParcelsSize(t *testing.T) {
	withSizedStructHost(func(sizedHost) {
		diag, free := sizedDiagnostic(diagnosticSize)
		defer free()
		writeDiagnostic(diag, errors.New("boom"))
		if !diagnosticWritten(diag) {
			t.Fatal("diagnostic was not written")
		}
		if diagnosticSizeField(diag) != diagnosticSize {
			t.Fatalf("Diagnostic.size was overwritten with %d", diagnosticSizeField(diag))
		}
	})
}

func TestWriteDiagnosticWritesTheRangeAndLinks(t *testing.T) {
	withSizedStructHost(func(sizedHost) {
		diag, free := sizedDiagnostic(diagnosticSize)
		defer free()
		writeDiagnostic(diag, &Diagnostic{
			Message: "unexpected token",
			CodeFrames: []CodeFrame{{
				FilePath: "/project/a.js",
				Highlights: []CodeHighlight{{
					StartLine:   1,
					StartColumn: 9,
					EndLine:     1,
					EndColumn:   12,
					Message:     "expected an expression",
				}},
			}},
			DocumentationURL: "https://parceljs.org/errors/example",
		})
		endLine, endColumn, highlight, docs := rangeAndLinks()
		if endLine != 1 || endColumn != 12 || highlight != "expected an expression" || docs != "https://parceljs.org/errors/example" {
			t.Fatalf("not written: %d:%d %q %q", endLine, endColumn, highlight, docs)
		}
	})
}

type recordingReporter struct {
	events []any
}

func (r *recordingReporter) BuildStart(_ *Options) error {
	r.events = append(r.events, "BuildStart")
	return nil
}

func (r *recordingReporter) Log(event *Log, _ *Options) error {
	r.events = append(r.events, event)
	return nil
}

func TestReportSkipsUndersizedAndUnknownEvents(t *testing.T) {
	previousFactory := pluginFactory
	defer func() { pluginFactory = previousFactory }()
	reporter := &recordingReporter{}
	pluginFactory = func(*Config, *Options) (any, error) { return reporter, nil }

	withSizedStructHost(func(sizedHost) {
		var state unsafe.Pointer
		if status := initPlugin(parcelAPI(), &state, nil); status != okStatus() {
			t.Fatalf("plugin initialization failed with status %d", status)
		}
		defer parcel_plugin_deinit(state)

		for _, test := range []struct {
			size      uintptr
			eventType uint8
			reported  bool
		}{
			{reportEventSize, eventBuildStart, true},
			{reportEventMinSize, eventLog, true},
			// An event a newer Parcel added.
			{reportEventSize, 200, false},
			// Too small to be any version of the struct.
			{reportEventMinSize - 1, eventBuildStart, false},
			{0, eventBuildStart, false},
		} {
			reporter.events = nil
			event, free := newReportEvent(test.size, test.eventType)
			parcel_plugin_report(event, 0, state, nil)
			free()
			if reported := len(reporter.events) == 1; reported != test.reported {
				t.Fatalf("event type %d with size %d: expected reported=%v, got %v", test.eventType, test.size, test.reported, reported)
			}
		}
	})
}

func TestTargetEnginesSetsSizeAndUnpacksVersions(t *testing.T) {
	withSizedStructHost(func(host sizedHost) {
		engines := targetWithHandle(1).Engines()
		if host.enginesSize() != enginesSize {
			t.Fatalf("expected Engines.size %d, got %d", enginesSize, host.enginesSize())
		}
		want := Engines{
			Browsers: Browsers{Chrome: Version{100, 0}, Safari: Version{15, 4}},
			Node:     Version{18, 2},
		}
		if engines != want {
			t.Fatalf("expected %+v, got %+v", want, engines)
		}
		if !engines.Electron.IsZero() || engines.Node.String() != "18.2" {
			t.Fatalf("unexpected versions %+v", engines)
		}
		if engines.Node.Compare(Version{18, 10}) >= 0 || engines.Node.Compare(Version{17, 9}) <= 0 {
			t.Fatal("expected versions to compare by major, then minor")
		}
	})
}

func TestVirtualResolveResultsSetLoadWhenParcelHasIt(t *testing.T) {
	// No path, so nothing is allocated through the host table.
	result := Virtual("", "")
	if !result.IsVirtual() {
		t.Fatal("expected a virtual result")
	}
	if load, err := writtenLoad(resolveResultSize, result); err != nil || !load {
		t.Fatalf("expected load set, got %v, %v", load, err)
	}
	if load, err := writtenLoad(resolveResultSize, Resolved("", "")); err != nil || load {
		t.Fatalf("expected load unset for a file, got %v, %v", load, err)
	}
	load, err := writtenLoad(resolveResultWithoutLoad, result)
	if err == nil || !strings.Contains(err.Error(), "virtual modules") || load {
		t.Fatalf("expected an error from a Parcel without load, got %v, %v", load, err)
	}
}
