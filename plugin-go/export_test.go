//go:build parceltest

package parcel

// The constants plugins have no use for, exported for constants_test.go, which
// is in another package, to check.
const (
	LinkCodeText       = linkCodeText
	LinkCodeRequire    = linkCodeRequire
	LinkCodeAssetID    = linkCodeAssetID
	LinkCodeBundleName = linkCodeBundleName
	LinkCodeBundleURL  = linkCodeBundleURL
	LinkCodeImportMap  = linkCodeImportMap
	LinkCodeQuoteStart = linkCodeQuoteStart
	LinkCodeQuoteEnd   = linkCodeQuoteEnd
)
