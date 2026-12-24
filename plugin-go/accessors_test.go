//go:build parceltest

package parcel

import (
	"errors"
	"strings"
	"testing"
)

func TestDependencyImportType(t *testing.T) {
	withAccessorHost(func() {
		for _, importType := range []ImportType{ImportTypeJavaScript, ImportTypeStyleSheet, ImportTypeURL, ImportTypeText, ImportTypeBytes, ImportTypeNone, ImportTypeAssets} {
			if got := dependencyWithHandle(uint64(importType)).ImportType(); got != importType {
				t.Errorf("expected import type %d, got %d", importType, got)
			}
		}
	})
}

func TestTransformerAssetDependencies(t *testing.T) {
	withAccessorHost(func() {
		dependencies := assetWithHandle(3).Dependencies()
		if len(dependencies) != 3 {
			t.Fatalf("expected 3 dependencies, got %d", len(dependencies))
		}
		for index, dependency := range dependencies {
			if got := rawDependency(dependency); got != uint64(100+index) {
				t.Errorf("dependency %d: expected handle %d, got %d", index, 100+index, got)
			}
		}
		if _, ok := assetWithHandle(3).Dependency(3); ok {
			t.Error("expected no dependency past the end")
		}
	})
}

func TestOptionsModeHMRAndLogLevel(t *testing.T) {
	withAccessorHost(func() {
		options := optionsWithHandle(uint64(LogVerbose))
		if got := options.Mode(); got != "staging" {
			t.Errorf("expected the custom mode, got %q", got)
		}
		if !options.HMR() || optionsWithHandle(uint64(LogWarn)).HMR() {
			t.Error("expected HMR only for the verbose options")
		}
		if got := optionsWithHandle(uint64(LogWarn)).LogLevel(); got != LogWarn {
			t.Errorf("expected LogWarn, got %v", got)
		}
	})
}

func TestAssetRefSourceMap(t *testing.T) {
	withSourceMapHost(func(mapped, unmapped *Asset) {
		if got := assetRefWithHandle(uint64(mapped.ptr)).SourceMap(); got != testSourceMap {
			t.Fatalf("expected %q, got %q", testSourceMap, got)
		}
		if got := assetRefWithHandle(uint64(unmapped.ptr)).SourceMap(); got != "" {
			t.Fatalf("expected no source map, got %q", got)
		}
	})
}

func TestResolveFailureCarriesParcelDiagnostics(t *testing.T) {
	withSizedStructHost(func(host sizedHost) {
		_, err := assetWithHandle(failedAsset).Resolve(DependencyOptions{Specifier: "./a"}, "")
		var diagnostic *Diagnostic
		if !errors.As(err, &diagnostic) {
			t.Fatalf("expected a *Diagnostic, got %v", err)
		}
		if diagnostic.Message != resolveFailure {
			t.Errorf("expected %q, got %q", resolveFailure, diagnostic.Message)
		}
		if diagnostic.parcelDiagnostics == 0 {
			t.Error("expected the error to stand for Parcel's diagnostics, to report them unchanged")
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
