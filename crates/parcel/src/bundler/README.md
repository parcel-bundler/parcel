# Parcel v3 bundle consolidation

The default bundler first groups assets by their required loading roots. In
production, after wiring dependencies, it consolidates shared JavaScript
payloads to reduce small files and excessive requests.

Configure it in the project's `.parcelrc`:

```json
{
  "extends": "@parcel/config-default",
  "bundler": {
    "plugin": "@parcel/bundler-default",
    "config": {
      "minBundleSize": 30000,
      "maxParallelRequests": 25,
      "firstPageLoadPriority": 0.67,
      "dependencyChangeRate": 0.1,
      "manualSharedBundles": []
    }
  }
}
```

| Option                  | Meaning                                                                                                                                                                                                                                                                                                                                                    |
| ----------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `minBundleSize`         | Minimum estimated bytes for eligible shared JS payloads. `0` disables this constraint.                                                                                                                                                                                                                                                                     |
| `maxParallelRequests`   | Maximum requests in each eager loading closure, excluding server and inline files. `0` disables this constraint.                                                                                                                                                                                                                                           |
| `firstPageLoadPriority` | Probability of ending a session after the first activation, from `0` to `1`. Higher values prioritize cold loads.                                                                                                                                                                                                                                          |
| `dependencyChangeRate`  | A number from `0` to `1`: relative edit frequency for assets without `AssetFlags::IS_SOURCE`. Source assets have weight `1`. Zero ignores dependency edits.                                                                                                                                                                                                |
| `manualSharedBundles`   | Ordered grouping rules with `assets` glob patterns and optional `types`. These outputs neither donate nor receive assets during consolidation.                                                                                                                                                                                                             |
| `compression`           | `"brotli"` (default), `"gzip"`, or `"none"`: the transfer compression bundles are served with. Selects the wire-size curve applied to sizes in cost estimates; non-`none` values also reward consolidating disjoint payloads (about 1KB of transfer per file removed). Consolidation is fully disabled only when this is `"none"` and both limits are `0`. |

Sizes come from `Content::estimate_size()`: buffer byte lengths, file metadata,
or the retained parser input size for JS/CSS ASTs. Estimation avoids printing
ASTs, packaging, minifying, or compressing content. These are estimates, not final transfer sizes. Non-JS outputs
retain their existing packaging behavior and count toward request limits when
eagerly loaded. Their constant byte costs do not affect JS merge comparisons.

## Server bundles and React client references

Node and React Server bundles load from disk. They keep their initial asset
placements and contribute no requests, transfer bytes or cache invalidation
weight to consolidation. Server roots still determine which client files a
page loads together.

A shared server module emits one file list for each React client reference.
For each client component and its synchronous dependencies, the optimizer
preserves a common copy where one exists. If a move removes a file from any
route using that reference, one replacement must cover all those routes.
The constraint follows the payload through later merges. Other routes can
still use their own copies, and lazy imports keep their own loading groups.

## Splitting JavaScript exports

Optimized applications can split a shared ES module when different loading
roots use different exports. For example, a framework can emit the following
code after transforming a route for the client.

```js
import {createReference} from './rpc';

registerRoute('profile');
export const save = /*#__PURE__*/ createReference('save');
export function View() { return 'Profile'; }
```

A route that imports only `View` still runs `registerRoute`. The call to
`createReference` can move with `save`. Its import can move too if evaluating
`./rpc` has no side effects. Both `/*#__PURE__*/` and `/*@__PURE__*/` apply
to a direct call or constructor invocation. Parcel checks the arguments
separately. A single annotation on a method chain doesn't establish that
evaluating the receiver and reading the method are safe.

The transformer turns `export default <expression>` into a declaration when
the module has other exports, so the same rules apply to it. For example,
`export default memo(View)` can move, because React's `memo` is annotated
and `View` is a function declared above.

A call can have no side effects and still read mutable state. When a local
callee captures another top-level binding or reads a global, Parcel keeps
the call in its original initialization order. For imported factories, the
splitter assumes an annotated call can safely run later.

The transformer records references between top-level statements and the
imports each statement reads. During reachability analysis, the bundler
propagates each export's roots to the declarations it uses, including private
helpers. Recursive declarations converge on the same roots. Statements with
identical root sets share a part. The normal consolidation rules still apply.

The initialization part keeps the original module's identity. It evaluates
effectful imports and top-level statements in source order, including class
static blocks and unannotated calls. Every other part depends on it, so bare
imports and named imports share one initialization. Functions, simple classes
and immutable values can move independently when safe. When a static import
references multiple synchronous parts, the packager reads their immutable
exports at import time so initialization precedes the next static import.

Loading roots, manual bundles, modules in dependency cycles, observed
namespaces, and unsupported syntax stay intact. Splitting works within each
environment, including ordinary modules in React Server Component builds.
Frameworks still handle RPC transforms and enforce client/server access rules.

### Differential testing

Run `JS_ORACLE_SEEDS=1000 cargo test -p parcel --test js_oracle -- --nocapture`
to compare generated ESM graphs with both production builds in QuickJS.
Only the optimization setting changes between builds. On failure the test
saves the inputs and emitted bundles, and prints a command to replay the
seed. Set `JS_ORACLE_SEED` to run one seed or to choose the start of a range.

## Policy

- Consider small shared payloads and payloads loaded by an over-budget context.
- Absorb a payload into existing compatible hosts, including shared hosts, or
  duplicate it into consumers. A selective move may retain the original file
  for consumers that still need it.
- Require matching packagers and targets. Preserve entry execution, lazy and URL
  addresses, stable names, inline/isolated boundaries, and manual grouping.
  This initial policy merges registration-only JS payloads; it does not merge
  CSS, raw resources, or independently addressable lazy bundles.
- Reject extra downloads in any existing loading context, extra copies within
  a context, new reference cycles, and moves that increase any request count.
  Dynamic imports awaited together, `Promise.all([import('a'), import('b')])`,
  never happen apart: the JS transformer numbers each such array as a
  `concurrent_group`, and JS targets exclusive to one such group in the same
  environment are one loading root with several members (`bundle_roots.rs`), so
  one file serves every import of the group. Modelled as separate roots,
  each could absorb a copy of their shared payload for the other's context
  to fetch again. A target also reached any other way, including a second
  concurrent group, conservatively keeps its own root.
- Protected outputs (entries, loading boundaries, lazy and URL targets) may
  donate copies of their payload, but only to relieve request pressure. The
  source bundle is never changed or removed, so every boundary stays
  addressable. This subsumes v2's "remove reused bundles" step: a reused
  bundle's consumer absorbs a copy while the lazy boundary remains.
- Rank beneficial moves by total cost reduction. Rank unavoidable increases by
  cost per excess request or undersized bundle/context occurrence removed.
- A merge may increase estimated cost only if the source bundle is below
  `minBundleSize` or the move reduces excess requests. Growing an undersized
  host alone cannot justify an increase. A cost-neutral merge must still
  reduce the remaining violations. Cost-reducing merges rank ahead
  of cost-increasing relief, so relief decisions see deduplicated sizes. With
  `compression: "none"` the wire curve is linear and only moves that
  deduplicate an asset can reduce cost, so beyond the limits only payloads
  overlapping another output are considered; a concave curve keeps every
  donor eligible.
- Run one greedy pass to a fixed point: stop when no acceptable move remains.
  Every accepted move strictly reduces the total request count over all
  contexts, bounding progress. This is a greedy heuristic, not a global
  optimum. A smallest-first fallback strategy and a separate post-search
  polish phase were folded into this single pass after simulation over
  ~51,000 graphs: versus the guarded two-strategy policy, the single pass
  improved 33 outcomes and regressed the 27 the fallback had won, all by at
  most ~2% of estimated cost, with roughly unchanged search time and less
  code. Reintroduce a completed-run comparison only with evidence at scale.

The cost is expected session JS transfer plus expected transfer invalidated by
one edit. Activations are sampled uniformly from roots that start a loading
context of their own: entries, roots that execute on load (HTML scripts),
lazy imports, and JS URL targets such as workers. Inline and isolated outputs,
parallel siblings, and URL assets always load inside another context and are
not sampled; on a storybook build they outnumbered real activations about 6:1,
which made two activations look ~6× less likely to share a payload and drove
widespread duplication into lazy roots.

A session ends after the first activation with probability
`firstPageLoadPriority` (0.67 by default). From the second activation on, it
continues with probability 0.75 until it reaches 20 distinct roots or runs
out of roots. This models about five distinct roots on average for sessions
that continue past the first, assuming enough roots. The continuation rate
and cap are heuristics.

The optimizer samples roots without replacement. A file needed by `k` of
`n` roots has probability `k / (n - i)` of being needed on the next visit
if none of the first `i` roots used it. Summing the probabilities of first use
counts a cached file once. Copies in separate files can each be downloaded.
The optimizer precomputes this probability for every consumer count once per
build, keeping each bundle cost lookup constant time.

Edit probability is proportional to source/dependency weights, and
an edit invalidates each complete file containing that asset. Transfer applies
the configured compression's two-piece wire-size curve to estimated sizes: the
first bytes of each file compress at a worse ratio, so each extra file costs
about 1KB of transfer, and consolidation pays until that flat saving is
outweighed by the merged file's larger edit-invalidation blast radius. The
curve parameters were fitted on a production react-spectrum storybook build by
`scripts/compression-measurement` (7-8% median per-file error, cross-validated
against measured pairwise merge savings). There is no soft request penalty, so
consolidation is never driven by request count alone; beyond the configured
constraints only strict cost reductions are kept.

After consolidation, bundle indices and references are remapped consistently.
Synthetic loaders and synchronous import bindings use stable bundle/asset
identities independently of bundle ordering. Incremental tests cross the size threshold in both directions and
toggle `.parcelrc` settings, comparing every output with a fresh build.

## CSS cascade order

CSS cascade order is semantic, so stylesheet bundles are planned from each
context's application order rather than by reachability class alone
(`style_order.rs`). For every loading context the concatenation of its CSS
bundles, in reference order, must equal its source-order sequence. Two
conditions make that possible: each bundle's internal order must agree with all
of its consumers, and each bundle's assets must be contiguous in every
consumer's sequence. A class is therefore split into segments wherever a
consumer interleaves a foreign stylesheet between neighbors, and a group whose
consumers order it inconsistently is duplicated whole per context (each context
positions its own copies and the last activation wins, as per-link markup would
natively), with a warning that names the conflicted stylesheets. Only the
segment that immediately precedes a stylesheet root asset in every consumer's
sequence may join that root's bundle, since the root bundle loads at the root's
own (last) position. CSS-specific order analysis lives in
`parcel-css::bundling::OrderAnalysis`. The bundler supplies its synchronous
dependency edges and each context's required assets; the analysis reads the
CSS ASTs and returns `OrderedContent`: an asset sequence and half-open
`keep_together` intervals. The partitioner only consumes these positions and
constraints, with no layer knowledge or CSS-specific core asset flags.

A sheet with `@layer` statements before its `@import`
rules establishes layer order ahead of its whole import closure, which no
arrangement of multiple links can reproduce, so that closure is privatized per
consumer into one file. A repeated
import likewise declares its layers — and every layer its closure declares
— at its first occurrence; when layer-declaring
content stands between that occurrence and the kept (last) instance, the span
through the importing sheet is privatized the same way so the packager can
emit the first-occurrence declaration in place. Repeats involving anonymous
layers are rejected: every occurrence of an anonymous layer is a distinct
layer, which merged emission cannot express. Reference
order is carried through to HTML `<link>` order and the runtime loader; the
loader inserts a fresh link even when the href is already present, because an
earlier activation may hold it at an incompatible position and a re-applied
cached stylesheet re-asserts this activation's order, and it inserts after the
document's last current stylesheet (which may sit in `<body>`) rather than
appending to `<head>`. The optimizer leaves
planned CSS order intact (only JS bundles are resorted into packaging order
after moves). The packager emits by walking the import claim forest in source
order, substituting each finally-claimed import in place, so layer statements
and the synthetic first-occurrence declarations of repeated imports keep their
positions by construction. Surviving external and cross-bundle `@import` rules
are hoisted to the top of the file in walk order (erroring when that would
change their cascade position or reverse a preceding conditional layer
declaration). The `css_oracle` integration test is a differential fuzzer for
this machinery: it generates random import graphs (layers, media, repeats),
builds them as two pages with shared bundles, and compares each page's
emitted cascade — winning value per selector under each media environment —
against a direct simulation of browser semantics over the sources
(`CSS_ORACLE_SEEDS` scales it, `CSS_ORACLE_SEED` replays one). CSS is not
run through lightningcss `minify()` at either the asset or the assembled
level: it merges same-name `@layer` statements and blocks across intervening
rules, which reorders layer declarations (both instances found by the
oracle); the printer still minifies syntax and applies browser targets.
Ordering
conflicts are usually an authoring bug; the
`order-interleave`, `order-conflict`, `order-root-binding`, and
`layer-order-*` fixtures cover the split, duplication, binding, and layer
statement paths.

Some limits are infeasible while preserving loading boundaries and zero extra
downloads. The bundler keeps a correct layout and emits a warning reporting
the remaining excess requests and undersized eligible occurrences. The minimum
does not apply to protected outputs. The request limit is a loading-graph
constraint, not a simulation of browser scheduling, compression, or latency.

Intersection outputs, over-fetching budgets, runtime constituent loading,
measured navigation weights, and package-specific edit rates remain future
experiments. Fixture examples live under `tests/fixtures/bundler/merge-*`;
their `options.config` explicitly selects the fixture's `.parcelrc`.

Availability and internalization fixtures whose shared payloads would otherwise
be consolidated set `minBundleSize: 0` in their own `.parcelrc`; their payloads
sit below the wire curve's knee, so compression-driven merges cannot reach them
either. Fixtures that must fully freeze placement also set
`compression: "none"`. The `merge-compression` fixture covers the curve
directly: identical sources consolidate under the default brotli curve and a
gzip curve, and stay apart with `compression: "none"`. Consolidated entry cycles
are covered separately by `merge-entry-cycle`, including independent execution
of each entry in development and production.

## Implementation costs

A move's effect is computed in closed form rather than by retraversing
loading closures. Hosts only receive payloads their consumers already load,
and a parent is only redirected to a host its consumers already load, so a
move cannot add a bundle to any closure: the only closure change is roots
that stop loading the source, which are exactly the roots none of whose
remaining parents (references, asset loads, or the root itself) still reach
it. Given those roots, request, byte, violation, and cost changes follow from
the source and hosts alone. Evaluating a candidate touches a few consumer
bitsets per host and parent, and does not copy the layout.

When a leaf bundle moves and redirects add no new edges, only paths ending
at that leaf can change. A reverse walk from the leaf through its remaining
parents updates one column of the reachability matrix. This case is common
when consolidating small parts of split modules.

Other moves rebuild reachability over live bundles in one pass with Tarjan's
algorithm. Each component's closure is the union of its members and the
finished closures of their successors. The optimizer then rebuilds parent
lists and per-bundle costs.
The move's hosts are re-measured and the source's consumer set is re-read
from the root rows; nothing else changes (see above), so the full consumer
transposition and per-root byte totals run only for a from-scratch state and
once at the end of the search. Storage is reused between rebuilds. The layout
tracks each asset's placements so overlap with a host and duplicate detection
never scan host contents. In debug builds every partial rebuild is compared
with a from-scratch state and with the candidate's predicted totals.

Candidates are not re-enumerated every round. They wait in a priority queue
keyed by score; a popped candidate is re-scored against the current state and
applied only while it still beats the next entry, otherwise it is re-queued
with its fresh score. Untouched candidates can only get worse (hosts grow,
pressure falls), so this reproduces the greedy order except when a score
improves, which is picked up on its next pop. A move regenerates candidates
only where new ones can appear: the source and hosts, bundles that gained the
hosts as parents, and sources the shrunken source newly qualifies to host. A
final full sweep runs when the queue empties, so the fixed point is still
"no acceptable move remains". Cost changes are sums of per-bundle differences
rather than a full re-sum, so tie-breaking among near-equal candidates can
differ from a full recomputation by float noise.

Unit tests apply every assessed candidate, accepted or rejected, to a copy of
the layout and compare the acceptance decision and predicted totals against
the full state calculation. The manual timing test disables that oracle.

A manual simulated-workload timing check covers small graphs, many assets,
many roots, narrow and broad sharing, and layouts already within the limits:

```sh
cargo test -p parcel --release --lib optimizer_workload_timings -- --ignored --nocapture
```
