// server-function-linker is a Parcel plugin written in Go that plays every role a
// framework needs:
//
//   - As a transformer (configured for *.server.js), it tags each module as a
//     server module.
//   - As a linker, it links two kinds of dependency. Each export of a server
//     module that the importer uses becomes a reference that knows the module's
//     ID, and calls the original. And a lazy import of a page resolves to its
//     bundle's URL, and a tag that preloads it.
//   - As a resolver, it resolves virtual:pages as linked, and generates it as a
//     linker: the URLs of the bundles of every page, and the names of the server
//     modules.
//   - As an entry resolver, it resolves the project directory to the app's client
//     entry, and a server entry, which it generates when the project doesn't have
//     its own server.js. Once the build finishes, it writes a manifest naming the
//     client's bundle.
//
// Build with:
//
//	go build -buildmode=c-shared -o server-function-linker.dylib .
package main

import (
	"errors"
	"fmt"
	"path/filepath"
	"sort"
	"strings"

	parcel "github.com/parcel-bundler/parcel/plugin-go/v3"
)

// pagesSpecifier is the module listing every page's URL and every server module,
// which only the complete bundle graph knows.
const pagesSpecifier = "virtual:pages"

// serverModule marks a module whose exports are server functions.
var serverModule = parcel.NewTag("server-module")

type ServerFunctionLinker struct{}

// Fails to compile if ServerFunctionLinker stops implementing one of its roles,
// which would otherwise only show up when Parcel calls it, or for the optional
// ones, not at all.
var _ interface {
	parcel.Transformer
	parcel.Resolver
	parcel.EntryResolver
	parcel.OutputGenerator
	parcel.Linker
	parcel.ModuleGenerator
} = (*ServerFunctionLinker)(nil)

func (*ServerFunctionLinker) Transform(asset *parcel.Asset, _ *parcel.Options) error {
	if strings.HasSuffix(asset.FilePath(), ".server.js") {
		asset.AddTag(serverModule)
	}
	return nil
}

func (*ServerFunctionLinker) ResolveEntry(path string, options *parcel.Options) ([]parcel.EntryOptions, error) {
	// Through Parcel, so the checks are tracked: creating server.js resolves the
	// entries again.
	if options.FileKind(path)&parcel.FileKindDir == 0 {
		return nil, nil
	}
	client := parcel.EntryOptions{
		FilePath: filepath.Join(path, "src/app.js"),
		Target: parcel.TargetOptions{
			Environment: parcel.EnvironmentBrowser,
			PublicURL:   parcel.Ptr("/static/"),
		},
	}
	server := parcel.EntryOptions{
		FilePath: filepath.Join(path, "server.js"),
		Target: parcel.TargetOptions{
			Environment:  parcel.EnvironmentNode,
			OutputFormat: parcel.Ptr(parcel.OutputFormatCommonJS),
			Engines:      &parcel.Engines{Node: parcel.Version{Major: 18}},
		},
	}
	if options.FileKind(server.FilePath)&parcel.FileKindFile == 0 {
		server.Code = parcel.Ptr("module.exports = 'generated server';\n")
	}
	return []parcel.EntryOptions{client, server}, nil
}

// GenerateOutputs generates a deployment manifest naming the client's bundle,
// written once bundles have their final names.
func (*ServerFunctionLinker) GenerateOutputs(_ string, graph *parcel.BundleGraph, _ *parcel.Options) ([]parcel.OutputFile, error) {
	for _, bundle := range graph.Bundles() {
		if bundle.Target().Environment() != parcel.EnvironmentBrowser || bundle.Type() != "js" {
			continue
		}
		name, ok := bundle.Name()
		if !ok {
			return nil, errors.New("the client bundle has no name")
		}
		return []parcel.OutputFile{{
			Path:     filepath.Join(bundle.Target().DistDir(), "manifest.json"),
			Contents: parcel.StringContent(fmt.Sprintf(`{"name": "app", "client": %q}`, name)),
		}}, nil
	}
	return nil, nil
}

func (*ServerFunctionLinker) Resolve(_ *parcel.Dependency, specifier, _ string, _ *parcel.Options) (parcel.ResolveResult, error) {
	if specifier == pagesSpecifier {
		return parcel.Linked(), nil
	}
	return parcel.ResolveResult{}, nil
}

func (*ServerFunctionLinker) Generate(graph *parcel.BundleGraph, dependency *parcel.GenerateDependency, _ *parcel.Options) (*parcel.LinkResult, error) {
	importer, ok := graph.Asset(dependency.Importer)
	if !ok {
		return nil, nil
	}
	// Another resolver may have resolved it as linked, for its own linker.
	if dep, ok := importer.Dependency(dependency.DependencyIndex); !ok || dep.Specifier() != pagesSpecifier {
		return nil, nil
	}

	type page struct {
		path   string
		bundle parcel.BundleIndex
	}
	var pages []page
	for index, bundle := range graph.Bundles() {
		entry, ok := bundle.MainEntryAsset()
		if !ok {
			continue
		}
		if asset, ok := graph.Asset(entry); ok && isPage(asset.FilePath()) {
			pages = append(pages, page{asset.FilePath(), parcel.BundleIndex(index)})
		}
	}
	sort.Slice(pages, func(i, j int) bool { return pages[i].path < pages[j].path })

	var code parcel.LinkedCode
	code.WriteString("exports.pages = [")
	for i, page := range pages {
		if i > 0 {
			code.WriteString(", ")
		}
		code.WriteBundleURL(page.bundle)
	}
	code.WriteString("];\n")

	var serverModules []string
	for _, asset := range graph.AssetsTagged(serverModule) {
		name := strings.TrimSuffix(filepath.Base(asset.FilePath()), ".server.js")
		serverModules = append(serverModules, fmt.Sprintf("%q", name))
	}
	sort.Strings(serverModules)
	fmt.Fprintf(&code, "exports.serverModules = [%s];\n", strings.Join(serverModules, ", "))
	return &parcel.LinkResult{Code: &code}, nil
}

func (*ServerFunctionLinker) Link(graph *parcel.BundleGraph, dependency *parcel.LinkDependency, _ *parcel.Options) (*parcel.LinkResult, error) {
	target, ok := graph.Asset(dependency.Target)
	if !ok {
		return nil, nil
	}

	if target.HasTag(serverModule) {
		var code parcel.LinkedCode
		for _, name := range graph.UsedExports(dependency.Target) {
			fmt.Fprintf(&code, "exports[%q] = {id: ", name)
			code.WriteAssetID(dependency.Target)
			fmt.Fprintf(&code, ", name: %q, call: (...args) => ", name)
			code.WriteRequire(dependency.Target)
			fmt.Fprintf(&code, "[%q](...args)};\n", name)
		}
		return &parcel.LinkResult{Code: &code}, nil
	}

	if dependency.Bundle != parcel.InvalidBundleIndex && isPage(target.FilePath()) {
		var preload parcel.LinkedCode
		preload.WriteString(`<link rel="modulepreload" href=`)
		preload.WriteBundleURL(dependency.Bundle)
		preload.WriteString(">")

		var code parcel.LinkedCode
		code.WriteString("module.exports = Promise.resolve({\n  __esModule: true,\n  url: ")
		code.WriteBundleURL(dependency.Bundle)
		code.WriteString(",\n  preload: ")
		code.WriteQuoted(&preload)
		code.WriteString(",\n});\n")
		return &parcel.LinkResult{Code: &code}, nil
	}
	return nil, nil
}

func isPage(path string) bool {
	return strings.Contains(filepath.ToSlash(path), "/pages/")
}

func init() {
	parcel.RegisterPlugin(func(_ *parcel.Config, _ *parcel.Options) (any, error) {
		return &ServerFunctionLinker{}, nil
	})
}

func main() {}
