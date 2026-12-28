//! Build the same generated ESM graph with production optimization off and on.
//! Compare both builds to the original modules in separate QuickJS runtimes.
//! The harness records initialization order, values,
//! exceptions, object identity and state across repeated lazy route loads.
//!
//! A failure saves the project and emitted bundles in a temporary directory.
//! JS_ORACLE_SEEDS=1000 cargo test -p parcel --test js_oracle
//! JS_ORACLE_SEED=42 cargo test -p parcel --test js_oracle -- --nocapture

#[path = "support/rng.rs"]
mod rng;

use parcel_core::{
  AssetFlags, BuildMode, BuildOptions, BundleFlags, Environment, FileSystem, LogLevel,
  MemoryFileSystem, OverlayFileSystem, PathId,
};
use parcel_plugin_js::create_runtime;
use rng::Rng;
use std::{collections::BTreeMap, fmt::Write, sync::Arc};

type Files = BTreeMap<String, String>;

const HARNESS: &str = r#"
const ids = new Map();
globalThis.events = [];
globalThis.mark = (label, value) => {
  events.push(typeof value === "number" ? [label, value] : label);
  return value;
};
globalThis.id = obj => {
  if (!ids.has(obj)) ids.set(obj, ids.size);
  return ids.get(obj);
};
// Lazy imports settle in any order, so their results are collected in the order they started.
globalThis.lazy = [];
globalThis.later = promise => { lazy.push(promise); };
globalThis.probe = fn => {
  try { return [id(fn), fn()]; }
  catch (e) {
    if (!(e instanceof RangeError && e.message.startsWith('probe'))) throw e;
    return [id(fn), e.name, e.message];
  }
};
"#;

/// The name of a random export of a generated module.
fn export_name(rng: &mut Rng, width: usize) -> String {
  if rng.chance(15) {
    "default".into()
  } else {
    format!("f{}", rng.below(width))
  }
}

/// An `import()` of a file without side effects, so when it loads isn't observable. It's a leaf, or
/// reads an export of module `i` itself, whose local names so far are `locals`.
fn lazy_import(rng: &mut Rng, files: &mut Files, i: usize, locals: &[String]) -> String {
  let (path, expected) = if locals.is_empty() || rng.chance(30) {
    let n = rng.below(3);
    files.insert(format!("lazy{n}.js"), format!("export const g = {n};"));
    (format!("./lazy{n}.js"), n.to_string())
  } else {
    let j = rng.below(locals.len());
    files.insert(
      format!("lazy{i}_{j}.js"),
      format!("import * as m from './m{i}.js';\nexport const g = m.f{j};"),
    );
    (format!("./lazy{i}_{j}.js"), locals[j].clone())
  };
  match rng.below(4) {
    0 => format!("import('{path}').then(m => m.g === {expected})"),
    1 => format!("import('{path}').then(({{g}}) => g === {expected})"),
    2 => format!("import('{path}').then(m => [m][0].g === {expected})"),
    _ => {
      format!(
        "(async () => {{ const {{g}} = await import('{path}'); return g === {expected}; }})()"
      )
    }
  }
}

// Every exported fN is callable, and so is the default. Edges point backwards so evaluating the
// generated expressions terminates, even when several paths share a callee.
fn module(rng: &mut Rng, files: &mut Files, i: usize, width: usize, lazy: bool) -> String {
  let mut js = String::new();
  let mut inputs = Vec::new();
  if i > 0 {
    for k in 0..=rng.below(3) {
      let dep = rng.below(i);
      let symbol = export_name(rng, width);
      writeln!(js, "import {{{symbol} as dep{k}}} from './m{dep}.js';").unwrap();
      inputs.push(format!("dep{k}()"));
    }
    if rng.chance(30) {
      writeln!(js, "import './m{}.js';", rng.below(i)).unwrap();
    }
  }

  writeln!(js, "const state = {{n: {i}}};").unwrap();
  js.push_str(
    "function make(fn) { return fn; }\nclass Box { constructor(fn) { this.fn = fn; } }\n",
  );
  if lazy {
    let import = lazy_import(rng, files, i, &[]);
    writeln!(js, "const load = () => {import};").unwrap();
  }
  if rng.chance(45) {
    writeln!(js, "mark('start{i}');").unwrap();
  }
  let mut locals = Vec::new();
  let default = rng.below(width);
  for j in 0..width {
    let label = format!("m{i}.{j}");
    let value = match rng.below(if lazy { 8 } else { 6 }) {
      0 if !inputs.is_empty() => inputs[rng.below(inputs.len())].clone(),
      1 if j > 0 => format!("{}()", locals[rng.below(j)]),
      2 => "state.n++".into(),
      3 => "id(state)".into(),
      4 => format!("mark('call{label}', state.n)"),
      6 => format!("(later(load()), '{label}')"),
      7 => format!(
        "(later({}), '{label}')",
        lazy_import(rng, files, i, &locals)
      ),
      _ => format!("'{label}'"),
    };
    let mut local = format!("f{j}");
    let decl = match rng.below(15) {
      0 => {
        local = format!("local{j}");
        format!("const {local} = function() {{ return {value}; }}; export {{{local} as f{j}}};")
      }
      1 => format!("export const f{j} = /*#__PURE__*/ make(() => {value});"),
      2 => format!(
        "const b{j} = /*@__PURE__*/ new Box(() => {value}); export const f{j} = () => b{j}.fn();"
      ),
      3 => format!("export const f{j} = /*#__PURE__*/ make(mark('arg{label}', () => {value}));"),
      4 => format!(
        "class C{j} {{ run() {{ return {value}; }} }} export function f{j}() {{ return new C{j}().run(); }}"
      ),
      5 => format!(
        "class C{j} {{ static {{ mark('static{label}'); }} static run() {{ return {value}; }} }} export const f{j} = () => C{j}.run();"
      ),
      6 => format!("const v{j} = mark('init{label}', state.n++); export const f{j} = () => v{j};"),
      7 => format!("export const f{j} = () => {value}, unused{j} = mark('unused{label}');"),
      8 => format!(
        "const data{j} = {{items: [() => {value}]}}; export const f{j} = () => data{j}.items[0]();"
      ),
      9 => format!("export function f{j}() {{ throw new RangeError('probe{label}'); }}"),
      10 if j == 0 => format!("let count = {i}; export function f{j}() {{ return ++count; }}"),
      11 if j == 0 => format!("const [v] = [() => {value}]; export var f{j} = () => v();"),
      10 => format!(
        "class C{j} {{ [mark('key{label}', 'run')]() {{ return {value}; }} }} export const f{j} = () => new C{j}().run();"
      ),
      11 => {
        format!("const v{j} = {{get x() {{return {value};}}}}; export const f{j} = () => v{j}.x;")
      }
      12 => format!("export const f{j} = () => {value};"),
      13 => format!(
        "function read{j}() {{ return state.n; }} const v{j} = /*#__PURE__*/ read{j}(); export function f{j}() {{ return v{j}; }}"
      ),
      14 if j == default => {
        format!("export default function f{j}() {{ return {value}; }} export {{f{j}}};")
      }
      _ => format!("export function f{j}() {{ return {value}; }}"),
    };
    locals.push(local);
    writeln!(js, "{decl}").unwrap();
    if j == default && !decl.starts_with("export default") {
      let local = &locals[rng.below(locals.len())];
      let expr = match rng.below(6) {
        0 => local.clone(),
        1 => format!("/*#__PURE__*/ make({local})"),
        2 => format!("/*#__PURE__*/ make(() => {value})"),
        3 => format!("make(() => {value})"),
        4 => format!("mark('default{i}', {local})"),
        _ => format!("() => {value}"),
      };
      writeln!(js, "export default {expr};").unwrap();
    }
    if rng.chance(20) {
      writeln!(js, "mark('after{label}', state.n++);").unwrap();
    }
    if lazy && rng.chance(10) {
      writeln!(js, "later({});", lazy_import(rng, files, i, &locals)).unwrap();
    }
  }
  js
}

fn generate(seed: u64) -> Files {
  let mut rng = Rng::new(seed);
  let mut files = Files::new();
  files.insert("package.json".into(), "{}".into());
  files.insert("yarn.lock".into(), String::new());
  if rng.chance(50) {
    files.insert(
      ".parcelrc".into(),
      include_str!("fixtures/bundler/export-splitting/.parcelrc").into(),
    );
  }
  files.insert("harness.js".into(), HARNESS.into());
  let modules = 3 + rng.below(5);
  let width = 3 + rng.below(4);
  let routes = 2 + rng.below(3);
  let shared = modules - 1;
  for i in 0..modules {
    let lazy = rng.chance(40);
    let source = module(&mut rng, &mut files, i, width, lazy);
    files.insert(format!("m{i}.js"), source);
  }
  files.insert(
    "barrel.js".into(),
    if rng.chance(50) {
      format!("export * from './m{shared}.js';")
    } else {
      let names = (0..width)
        .map(|i| format!("f{i}"))
        .collect::<Vec<_>>()
        .join(", ");
      format!("export {{{names}}} from './m{shared}.js';")
    },
  );

  let mut index = String::new();
  if rng.chance(50) {
    writeln!(index, "import './m{}.js';", rng.below(modules)).unwrap();
  }
  index.push_str("globalThis.output = (async () => {\n  const results = [];\n");
  for r in 0..=routes {
    let mut imports = String::new();
    let mut calls = Vec::new();
    for k in 0..=rng.below(4) {
      let dep = if k == 0 { shared } else { rng.below(modules) };
      let name = if dep == shared && rng.chance(40) {
        "barrel".into()
      } else {
        format!("m{dep}")
      };
      let j = if k == 0 { r % width } else { rng.below(width) };
      let local = format!("use{k}");
      if rng.chance(10) {
        writeln!(imports, "import * as {local} from './{name}.js';").unwrap();
        calls.push(format!("probe({local}.f{j})"));
      } else if name != "barrel" && rng.chance(20) {
        // Barrels don't re-export defaults.
        writeln!(imports, "import {local} from './{name}.js';").unwrap();
        calls.push(format!("probe({local})"));
      } else {
        writeln!(imports, "import {{f{j} as {local}}} from './{name}.js';").unwrap();
        calls.push(format!("probe({local})"));
      }
    }
    let values = calls.join(", ");
    if r == 0 {
      index = format!("{imports}{index}  results.push([{values}]);\n");
    } else {
      files.insert(
        format!("r{r}.js"),
        format!("{imports}mark('route{r}');\nexport default () => [{values}];\n"),
      );
    }
  }
  let mut order: Vec<_> = (1..=routes).collect();
  for n in (2..=routes).rev() {
    order.swap(n - 1, rng.below(n));
  }
  order.push(order[0]);
  for r in order {
    writeln!(
      index,
      "  mark('load{r}'); results.push((await import('./r{r}.js')).default());"
    )
    .unwrap();
  }
  index.push_str("  return {results, events, lazy: await Promise.all(lazy)};\n})();\n");
  // Import cycles are safe here: only function bodies read other modules'
  // bindings, after initialization. No call cycle is introduced.
  if rng.chance(20) {
    let from = rng.below(shared);
    let to = from + 1 + rng.below(shared - from);
    writeln!(
      files.get_mut(&format!("m{from}.js")).unwrap(),
      "import './m{to}.js';"
    )
    .unwrap();
  }
  // Some packages let Parcel bypass the re-export module. The leaf
  // modules still have observable top-level effects.
  if rng.chance(50) {
    files.insert(
      "package.json".into(),
      r#"{"sideEffects":["./index.js","./harness.js","./m*.js","./r*.js"]}"#.into(),
    );
  }
  files.insert(
    "index.js".into(),
    format!("import './harness.js';\n{index}"),
  );
  files
}

fn run(
  fs: Arc<dyn FileSystem>,
  cwd: PathId,
  entries: Vec<std::path::PathBuf>,
) -> serde_json::Value {
  create_runtime(fs, &Default::default(), cwd, Environment::Browser)
    .unwrap()
    .with(|ctx| {
      ctx
        .globals()
        .set("document", rquickjs::Object::new(ctx.clone()))?;
      for path in entries {
        rquickjs::Module::import(ctx, path.to_str().unwrap().to_owned())?
          .finish::<rquickjs::Value>()?;
      }
      let promise: rquickjs::Promise = ctx.globals().get("output")?;
      let value = promise.finish::<rquickjs::Value>()?;
      Ok(rquickjs_serde::from_value(value).unwrap())
    })
    .unwrap()
}

fn check(files: &Files, artifacts: &mut Files) -> usize {
  let input = OverlayFileSystem::new();
  let root = std::env::current_dir()
    .unwrap()
    .join("target/parcel-js-oracle");
  let cwd = PathId::new(&root);
  input.create_dir_all(cwd).unwrap();
  for (name, source) in files {
    input
      .write(PathId::new(&root.join(name)), source.as_bytes())
      .unwrap();
  }
  let input = Arc::new(input);
  let source = run(input.clone(), cwd, vec![root.join("index.js")]);
  let mut build_and_run = |optimize: bool| {
    let output = Arc::new(MemoryFileSystem::new());
    let graph = parcel::build(
      &vec!["index.js".into()],
      BuildOptions {
        mode: BuildMode::Production,
        optimize: Some(optimize),
        content_hash: Some(false),
        source_map: None,
        env: [("NODE_ENV".into(), "production".into())].into(),
        input_fs: input.clone(),
        output_fs: output.clone(),
        log_level: LogLevel::Verbose,
        config: files.contains_key(".parcelrc").then(|| ".parcelrc".into()),
        cwd,
        dist_dir: None,
        public_url: Default::default(),
        hmr: None,
        reporters: Vec::new(),
      },
    )
    .unwrap();
    let parts = graph
      .asset_graph
      .assets
      .iter()
      .filter(|a| a.flags.contains(AssetFlags::SPLIT_PART))
      .count();
    let mut entries = Vec::new();
    for bundle in &graph.bundles {
      let path = bundle.dist_path();
      let dir = if optimize { "optimized" } else { "baseline" };
      artifacts.insert(
        format!("{dir}/{}", path.file_name()),
        output.read_to_string(path).unwrap(),
      );
      if bundle.flags.contains(BundleFlags::ENTRY) {
        entries.push(path.to_path_buf());
      }
    }
    (run(output, cwd, entries), parts)
  };
  let (baseline, original_parts) = build_and_run(false);
  assert_eq!(original_parts, 0);
  let (optimized, parts) = build_and_run(true);
  pretty_assertions::assert_eq!(source, baseline, "unoptimized bundle differs from source");
  pretty_assertions::assert_eq!(
    baseline,
    optimized,
    "optimization changed behavior ({parts} parts)"
  );
  parts
}

#[test]
fn optimized_js_matches_unoptimized() {
  let first = std::env::var("JS_ORACLE_SEED")
    .ok()
    .map(|s| s.parse::<u64>().unwrap());
  let count = std::env::var("JS_ORACLE_SEEDS")
    .map(|s| s.parse::<u64>().unwrap())
    .unwrap_or(if first.is_some() { 1 } else { 32 });
  let mut split_graphs = 0;
  assert!(count > 0, "JS_ORACLE_SEEDS must be positive");
  for offset in 0..count {
    let seed = first.unwrap_or(0).wrapping_add(offset);
    let files = generate(seed);
    let mut artifacts = Files::new();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
      check(&files, &mut artifacts)
    }));
    match result {
      Ok(parts) => split_graphs += u64::from(parts > 0),
      Err(err) => {
        let dir =
          std::env::temp_dir().join(format!("parcel-js-oracle-{}-{seed}", std::process::id()));
        for (name, text) in files.into_iter().chain(artifacts) {
          let path = dir.join(name);
          std::fs::create_dir_all(path.parent().unwrap()).unwrap();
          std::fs::write(path, text).unwrap();
        }
        eprintln!(
          "Replay with JS_ORACLE_SEED={seed} cargo test -p parcel --test js_oracle\nFiles saved in {dir:?}"
        );
        std::panic::resume_unwind(err);
      }
    }
  }
  eprintln!("JS oracle: {count} graphs, {split_graphs} split");
  if first.is_none() && count >= 32 {
    assert!(split_graphs > 0);
  }
}
