# Parcel plugins in Go

`github.com/parcel-bundler/parcel/plugin-go/v3` builds native [Parcel](https://parceljs.org)
plugins in Go: transformers, resolvers, namers, optimizers, reporters, linkers and entry resolvers,
compiled to a shared library that Parcel loads directly.

```sh
go get github.com/parcel-bundler/parcel/plugin-go/v3
```

## A plugin

A plugin is any value implementing the interfaces for one or more roles, returned by the factory
passed to `parcel.RegisterPlugin`. Parcel calls the methods for the role the `.parcelrc` gives the
plugin:

| `.parcelrc` | Interfaces |
| --- | --- |
| `transformers` | `parcel.Transformer` |
| `resolvers` | `parcel.Resolver`, `parcel.Loader` if it returns `parcel.Virtual` results, whose `Load` generates each virtual module's contents when it's transformed, and `parcel.ModuleGenerator` if it returns `parcel.Generated` results, whose `Generate` generates each module from the bundle graph |
| `namers` | `parcel.Namer` |
| `optimizers` | `parcel.Optimizer` |
| `reporters` | One per kind of event it handles: any of `parcel.BuildStartReporter`, `parcel.BuildSuccessReporter`, `parcel.BuildFailureReporter` and `parcel.LogReporter` |
| `linkers` | One per kind of module it generates: either or both of `parcel.Linker` and `parcel.EntryLinker` |
| `entryResolvers` | `parcel.EntryResolver`, and optionally `parcel.OutputGenerator` |

```go
package main

import (
	"encoding/json"
	"fmt"

	parcel "github.com/parcel-bundler/parcel/plugin-go/v3"
)

type TxtTransformer struct{}

// Fails to compile if TxtTransformer stops implementing parcel.Transformer. Without it, a
// mistyped method signature only shows up when Parcel calls the plugin.
var _ parcel.Transformer = (*TxtTransformer)(nil)

func (*TxtTransformer) Transform(asset *parcel.Asset, _ *parcel.Options) error {
	content, err := asset.Content()
	if err != nil {
		return err
	}
	// A JSON string is a JavaScript string literal.
	literal, err := json.Marshal(content)
	if err != nil {
		return err
	}
	asset.SetContent(fmt.Sprintf("export default %s;\n", literal))
	asset.SetType("js")
	return nil
}

func init() {
	// Called for each .parcelrc entry naming the plugin, with that entry's config.
	// config.Bytes is its JSON, and config.ResolvePath resolves a path in it
	// against the .parcelrc. Read files with options.ReadFile, so Parcel
	// reinitializes the plugin when they change.
	parcel.RegisterPlugin(func(config *parcel.Config, options *parcel.Options) (any, error) {
		return &TxtTransformer{}, nil
	})
}

// c-shared libraries need a main package, but never run its main.
func main() {}
```

More are in [examples](examples), one per kind of plugin.

## Entry resolvers

An entry resolver resolves an entry the build was given, such as the project directory, to the
entries to build, with a target for each. It can generate an entry the project doesn't have with
`Code`. Return `nil` to leave the path to the next entry resolver.

```go
func (*Framework) ResolveEntry(path string, options *parcel.Options) ([]parcel.EntryOptions, error) {
	// Through Parcel, so creating the directory later resolves the entries again.
	if options.FileKind(filepath.Join(path, "app"))&parcel.FileKindDir == 0 {
		return nil, nil
	}
	return []parcel.EntryOptions{{
		FilePath: filepath.Join(path, "server.js"),
		Code:     parcel.Ptr("export {default} from './app/root.js';"),
		Target: parcel.TargetOptions{
			Environment:        parcel.EnvironmentNode,
			OutputFormat:       parcel.Ptr(parcel.OutputFormatESModule),
			IncludeNodeModules: parcel.Ptr(true),
			Defines:            map[string]string{"__SERVER__": "true"},
			// The target of code the server's switches to the browser.
			Environments: []parcel.TargetOptions{{
				Environment: parcel.EnvironmentBrowser,
				PublicURL:   parcel.Ptr("/static/"),
			}},
		},
	}}, nil
}
```

What a target leaves unset is filled in as for any entry. Fields whose zero value is a setting of its
own are pointers, which `parcel.Ptr` makes from a value.

An entry resolver that implements `parcel.OutputGenerator` also generates files from the finished
build, once every bundle has its final name, such as a deployment platform's configuration. It gets
each entry's bundle, whose target has the directory it was written to.

## Linkers

Linkers run once the bundle graph is complete, before packaging, and generate modules from it:

- `Link` replaces what an importer sees for a dependency, such as a server function with a reference
  to it. It's called for every dependency, so return `nil` quickly for those it doesn't handle.
- `LinkEntry` generates a module that runs when a bundle starts, before its entries.

A resolver can generate modules from the bundle graph too, such as one listing every route's bundle.
Return `parcel.Generated()` from `Resolve`, and implement `Generate`, which is called for each
dependency resolved that way.

The IDs and names of assets and bundles aren't known until the module is packaged, so its code is a
`parcel.GeneratedCode`, which Parcel fills them in to. It's an `io.Writer` for the rest:

```go
func (*Framework) Link(graph *parcel.BundleGraph, dependency *parcel.LinkDependency, _ *parcel.Options) (*parcel.GeneratedModule, error) {
	isLinked := false
	exports := map[string]*parcel.GeneratedCode{}
	for _, symbol := range graph.DependencySymbols(dependency.Importer, dependency.DependencyIndex) {
		asset, ok := graph.Asset(symbol.Asset)
		if !ok {
			continue
		}
		code := &parcel.GeneratedCode{}
		if asset.HasTag(serverFunctions) {
			isLinked = true
			code.WriteString("{id: ")
			code.WriteAssetID(symbol.Asset)
			fmt.Fprintf(code, ", name: %q}", symbol.ExportName)
		} else {
			code.WriteImportSymbol(symbol.Asset, symbol.ExportName)
		}
		exports[symbol.Name] = code
	}
	if !isLinked {
		return nil, nil
	}
	return &parcel.GeneratedModule{Exports: exports}, nil
}
```

`DependencySymbols` has the symbols an import uses, and the assets they come from, which may be ones the
imported file re-exports. The module replaces all of them, so pass through those the linker doesn't
handle with `WriteImportSymbol`. `WriteRequire` evaluates a module where it's written instead, for
loading it later.

`serverFunctions` is a tag, a marker a transformer puts on an asset with `asset.AddTag`, or a resolver
with `parcel.Resolved(path, "").WithTag(tag)`, for a linker to find it by. Tags are namespaced by the
plugin's module path. Declare your own with `parcel.NewTag`, and name another plugin's with
`parcel.TagOf`:

```go
var serverFunctions = parcel.NewTag("server-functions")
```

[server-function-linker](examples/server-function-linker) uses all of these together.

## Building and loading it

Build a shared library with cgo:

```sh
go build -buildmode=c-shared -o plugin.dylib .   # .so on Linux, .dll on Windows
```

Then give the plugin a package.json declaring the plugin ABI it was built for, and the library to
load while you develop it:

```json
{
  "name": "parcel-transformer-txt",
  "engines": { "parcel": "^3.0.0-0" },
  "parcel": {
    "abi": 1,
    "devLibrary": "./plugin"
  }
}
```

Parcel appends this platform's extension to `devLibrary`, so build to `plugin.dylib`, `plugin.so`
or `plugin.dll` to match. A `.parcelrc` can then name the plugin by its package name, as users
will:

```json
{
  "extends": "@parcel/config-default",
  "transformers": { "*.txt": ["parcel-transformer-txt"] }
}
```

To publish, build for every platform with the reusable workflow described in
[.github/scripts/native-plugin](../.github/scripts/native-plugin/README.md), which also publishes a
package per platform and removes `devLibrary`.

## Things to know

- **Threads.** Parcel calls one plugin from many goroutines at once: transforms and resolves run in
  parallel, as do linkers and optimizers. Guard any state that changes with a mutex or atomics.
- **Lifetimes.** Everything a method receives, such as `*Asset`, `*Options` and `*BundleGraph`, and
  everything obtained from them, is valid only until the method returns. Never keep one, or use it
  from a goroutine that outlives the call.
- **Errors.** Return an `error` to fail a call. Return a `*parcel.Diagnostic` (directly or wrapped
  with `%w`) for code frames, hints, or a documentation link. An error from a call into Parcel,
  such as `Asset.Content`, carries Parcel's own diagnostics, which returning it reports unchanged.
  Panics are recovered and reported as diagnostics.
- **Text.** Strings marked as text must be valid UTF-8. A Go string can hold any bytes, so the SDK
  checks, and stores content that is not UTF-8 as bytes.
- **Custom content.** A transformer can keep its own data on an asset until it is packaged, such as
  a parsed AST: see [CUSTOM_CONTENT.md](CUSTOM_CONTENT.md).

## Testing the SDK

The package's tests use cgo helpers that are kept out of plugin builds with a build tag:

```sh
go test -tags parceltest ./...
```
