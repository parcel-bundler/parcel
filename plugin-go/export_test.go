//go:build parceltest

package parcel

// The constants plugins have no use for, exported for constants_test.go, which
// is in another package, to check.
const (
	CodePartText         = codePartText
	CodePartRequire      = codePartRequire
	CodePartAssetID      = codePartAssetID
	CodePartBundleName   = codePartBundleName
	CodePartBundleURL    = codePartBundleURL
	CodePartImportMap    = codePartImportMap
	CodePartQuoteStart   = codePartQuoteStart
	CodePartQuoteEnd     = codePartQuoteEnd
	CodePartImportSymbol = codePartImportSymbol
)
