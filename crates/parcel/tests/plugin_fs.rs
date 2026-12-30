//! What a change to a file a JS plugin read through the `fs` of its call invalidates, for each
//! kind of plugin, as opposed to a read through the `fs` module, which rebuilds from scratch.

use std::{path::PathBuf, sync::Arc};

use parcel::make_parcel;
use parcel_core::{
  BuildMode, BuildOptions, FileSystem, LogLevel, MemoryFileSystem, OverlayFileSystem, Parcel,
  PathId,
};

/// A project in memory, in a directory under the repository, so that its plugins find
/// `@parcel/plugin` in the repository's `node_modules`.
struct Project {
  fs: Arc<OverlayFileSystem>,
  output_fs: Arc<MemoryFileSystem>,
  root: PathBuf,
  parcel: Parcel,
}

/// What a change invalidated, and what the build after it did.
#[derive(Debug, PartialEq)]
struct Rebuild {
  config_changed: bool,
  repackaged: bool,
  /// Whether any asset was transformed again.
  transformed: bool,
}

impl Project {
  /// Builds the project `name` with `files`, and `entry` (a path in it, or "." for its directory).
  #[track_caller]
  fn new(name: &str, entry: &str, files: &[(&str, &str)]) -> Project {
    Project::with_mode(name, &[entry], files, BuildMode::Development)
  }

  /// [`new`](Self::new), with several `entries`, built in `mode`.
  #[track_caller]
  fn with_mode(name: &str, entries: &[&str], files: &[(&str, &str)], mode: BuildMode) -> Project {
    let fs = Arc::new(OverlayFileSystem::new());
    let output_fs = Arc::new(MemoryFileSystem::new());
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
      .join("tests/fixtures/js-plugins")
      .join(name);
    // A lockfile makes the directory the project's root, where its `.parcelrc` is.
    for (path, contents) in [("yarn.lock", "")].iter().chain(files) {
      let path = PathId::new(&root.join(path));
      fs.create_dir_all(path.parent().unwrap()).unwrap();
      fs.write(path, contents.as_bytes()).unwrap();
    }
    let options = BuildOptions {
      mode,
      optimize: None,
      content_hash: None,
      source_map: None,
      env: Default::default(),
      log_level: LogLevel::Error,
      input_fs: fs.clone(),
      output_fs: output_fs.clone(),
      config: None,
      cwd: PathId::new(&root),
      dist_dir: None,
      public_url: "/".into(),
      hmr: None,
      reporters: Vec::new(),
    };
    let entries = entries
      .iter()
      .map(|entry| root.join(entry).to_string_lossy().into_owned())
      .collect();
    let mut parcel = make_parcel(&entries, options).expect("Parcel::new failed");
    parcel.build().expect("initial build failed");
    Project {
      fs,
      output_fs,
      root,
      parcel,
    }
  }

  /// Writes `contents` to the project's file `path`, and rebuilds.
  #[track_caller]
  fn change(&mut self, path: &str, contents: &str) -> Rebuild {
    self.change_counting(path, contents).0
  }

  /// [`change`](Self::change), also returning how many assets were transformed again.
  #[track_caller]
  fn change_counting(&mut self, path: &str, contents: &str) -> (Rebuild, usize) {
    let path = PathId::new(&self.root.join(path));
    let existed = self.fs.read(path).is_ok();
    self.fs.write(path, contents.as_bytes()).unwrap();
    let (changed, created) = if existed {
      (vec![path], vec![])
    } else {
      (vec![], vec![path])
    };
    let invalidated = self.parcel.invalidate(&changed, &created, &[]).unwrap();
    assert!(invalidated.needs_rebuild(), "nothing to rebuild");
    let result = self.parcel.build_with_changes().expect("rebuild failed");
    assert_eq!(invalidated.repackage, result.repackaged);
    (
      Rebuild {
        config_changed: invalidated.config_changed,
        repackaged: result.repackaged,
        transformed: !invalidated.affected.is_empty(),
      },
      invalidated.affected.len(),
    )
  }

  /// The output file `name` in `dist`.
  #[track_caller]
  fn output(&self, name: &str) -> String {
    let path = PathId::new(&self.root.join("dist").join(name));
    self
      .output_fs
      .read_to_string(path)
      .unwrap_or_else(|_| panic!("no output {name}"))
  }
}

/// Only the asset is transformed again.
const TRANSFORMED: Rebuild = Rebuild {
  config_changed: false,
  repackaged: false,
  transformed: true,
};

/// Every bundle is named, linked and packaged again, without transforming any asset.
const REPACKAGED: Rebuild = Rebuild {
  config_changed: false,
  repackaged: true,
  transformed: false,
};

/// Everything is built again from scratch.
const FROM_SCRATCH: Rebuild = Rebuild {
  config_changed: true,
  repackaged: false,
  transformed: false,
};

#[test]
fn resolver_fs_reads_invalidate_only_the_importer() {
  let mut project = Project::new(
    "plugin-fs-resolver",
    "index.js",
    &[
      (
        ".parcelrc",
        r#"{"extends": "@parcel/config-default", "resolvers": ["./resolver.mjs", "..."]}"#,
      ),
      (
        "index.js",
        "import {value, fromModule, exists} from 'virtual:value';\noutput = [value, fromModule, exists];\n",
      ),
      (
        "resolver.mjs",
        r#"
          import {Resolver} from '@parcel/plugin';
          import nodeFs from 'fs';
          import path from 'path';

          export default new Resolver({
            resolve({specifier, options, fs}) {
              if (specifier !== 'virtual:value') {
                return null;
              }
              let read = file => fs.readFileSync(path.join(options.projectRoot, file), 'utf8');
              let value = read('value.txt');
              let fromModule = nodeFs.readFileSync(path.join(options.projectRoot, 'module.txt'), 'utf8');
              let exists = fs.existsSync(path.join(options.projectRoot, 'optional.txt'));
              return {
                filePath: path.join(options.projectRoot, 'value.js'),
                code: `export const value = ${JSON.stringify(value)}, fromModule = ${JSON.stringify(fromModule)}, exists = ${exists};`,
              };
            },
          });
        "#,
      ),
      ("value.txt", "one"),
      ("module.txt", "one"),
    ],
  );

  assert_eq!(project.change("value.txt", "two"), TRANSFORMED);
  assert!(project.output("index.js").contains(r#"value = "two""#));
  // Checking a file exists depends on whether it does.
  assert_eq!(project.change("optional.txt", ""), TRANSFORMED);
  assert!(project.output("index.js").contains("exists = true"));
  // A read through the fs module is tracked like configuration.
  assert_eq!(project.change("module.txt", "two"), FROM_SCRATCH);
  assert!(project.output("index.js").contains(r#"fromModule = "two""#));
}

#[test]
fn resolver_load_reads_invalidate_only_the_loaded_asset() {
  let mut project = Project::new(
    "plugin-fs-resolver-load",
    "index.js",
    &[
      (
        ".parcelrc",
        r#"{"extends": "@parcel/config-default", "resolvers": ["./resolver.mjs", "..."]}"#,
      ),
      (
        "index.js",
        "import {value, loads} from 'virtual:value';\nimport {other} from './other.js';\noutput = [value, loads, other];\n",
      ),
      (
        "other.js",
        "import {value} from 'virtual:value';\nexport const other = value;\n",
      ),
      (
        "resolver.mjs",
        r#"
          import {Resolver} from '@parcel/plugin';
          import path from 'path';

          let loads = 0;

          export default new Resolver({
            resolve({specifier, options}) {
              if (specifier !== 'virtual:value') {
                return null;
              }
              return {filePath: path.join(options.projectRoot, 'value.js'), load: true};
            },
            load({asset, fs}) {
              loads++;
              let value = fs.readFileSync(path.join(path.dirname(asset.filePath), 'value.txt'), 'utf8');
              return `export const value = ${JSON.stringify(value)}, loads = ${loads};`;
            },
          });
        "#,
      ),
      ("value.txt", "one"),
    ],
  );

  // Loaded once, though two assets import it.
  assert!(project.output("index.js").contains("loads = 1"));
  // Only the virtual module is loaded and transformed again, not the assets importing it.
  assert_eq!(
    project.change_counting("value.txt", "two"),
    (TRANSFORMED, 1)
  );
  assert!(project.output("index.js").contains(r#"value = "two""#));
}

#[test]
fn entry_resolver_fs_reads_resolve_the_entries_again() {
  let mut project = Project::new(
    "plugin-fs-entry-resolver",
    ".",
    &[
      (
        ".parcelrc",
        r#"{"extends": "@parcel/config-default", "entryResolvers": ["./entry-resolver.mjs", "..."]}"#,
      ),
      (
        "entry-resolver.mjs",
        r#"
          import {EntryResolver} from '@parcel/plugin';
          import path from 'path';

          export default new EntryResolver({
            resolve({path: dir, options, fs}) {
              if (dir !== options.projectRoot) {
                return null;
              }
              let value = fs.readFileSync(path.join(dir, 'value.txt'), 'utf8');
              return [{filePath: path.join(dir, 'index.js'), code: `output = ${JSON.stringify(value)};`}];
            },
          });
        "#,
      ),
      ("value.txt", "one"),
    ],
  );

  assert_eq!(project.change("value.txt", "two"), FROM_SCRATCH);
  assert!(project.output("index.js").contains(r#"output = "two""#));
}

#[test]
fn linker_and_generate_fs_reads_link_and_package_again() {
  let mut project = Project::new(
    "plugin-fs-linker",
    "index.js",
    &[
      (
        ".parcelrc",
        r#"{"extends": "@parcel/config-default", "resolvers": ["./resolver.mjs", "..."], "linkers": ["./linker.mjs", "..."]}"#,
      ),
      (
        "index.js",
        "import {linked} from './target.js';\nimport {generated} from 'virtual:generated';\noutput = [linked, generated];\n",
      ),
      ("target.js", "export const linked = 'target';\n"),
      (
        "resolver.mjs",
        r#"
          import {Resolver, code} from '@parcel/plugin';
          import path from 'path';

          let read = (fs, options, file) => JSON.stringify(fs.readFileSync(path.join(options.projectRoot, file), 'utf8'));

          export default new Resolver({
            resolve({specifier}) {
              return specifier === 'virtual:generated' ? {generate: true} : null;
            },
            generate({options, fs}) {
              return {code: code`exports.generated = ${read(fs, options, 'generate.txt')};`};
            },
          });
        "#,
      ),
      (
        "linker.mjs",
        r#"
          import {Linker, code} from '@parcel/plugin';
          import path from 'path';

          let read = (fs, options, file) => JSON.stringify(fs.readFileSync(path.join(options.projectRoot, file), 'utf8'));

          export default new Linker({
            link({dependency, options, fs}) {
              if (dependency.specifier !== './target.js') {
                return null;
              }
              return {code: code`exports.linked = ${read(fs, options, 'link.txt')};`};
            },
            linkEntry({options, fs}) {
              return {code: code`globalThis.entry = ${read(fs, options, 'entry.txt')};`};
            },
          });
        "#,
      ),
      ("link.txt", "one"),
      ("generate.txt", "one"),
      ("entry.txt", "one"),
    ],
  );

  for (file, expected) in [
    ("link.txt", r#"exports.linked = "two""#),
    ("generate.txt", r#"exports.generated = "two""#),
    ("entry.txt", r#"globalThis.entry = "two""#),
  ] {
    assert_eq!(project.change(file, "two"), REPACKAGED, "{file}");
    assert!(project.output("index.js").contains(expected), "{file}");
  }
}

#[test]
fn namer_fs_reads_name_and_package_again() {
  let mut project = Project::new(
    "plugin-fs-namer",
    "index.js",
    &[
      (
        ".parcelrc",
        r#"{"extends": "@parcel/config-default", "namers": ["./namer.mjs", "..."]}"#,
      ),
      ("index.js", "output = 'index';\n"),
      (
        "namer.mjs",
        r#"
          import {Namer} from '@parcel/plugin';
          import path from 'path';

          export default new Namer({
            name({options, fs}) {
              return fs.readFileSync(path.join(options.projectRoot, 'name.txt'), 'utf8') + '.js';
            },
          });
        "#,
      ),
      ("name.txt", "one"),
    ],
  );

  assert!(project.output("one.js").contains("output = 'index'"));
  assert_eq!(project.change("name.txt", "two"), REPACKAGED);
  assert!(project.output("two.js").contains("output = 'index'"));
}

#[test]
fn optimizer_fs_reads_package_again() {
  let mut project = Project::new(
    "plugin-fs-optimizer",
    "index.js",
    &[
      (
        ".parcelrc",
        r#"{"extends": "@parcel/config-default", "optimizers": {"*.js": ["./optimizer.mjs"]}}"#,
      ),
      ("index.js", "output = 'index';\n"),
      (
        "optimizer.mjs",
        r#"
          import {Optimizer} from '@parcel/plugin';
          import path from 'path';

          export default new Optimizer({
            optimize({contents, options, fs}) {
              let banner = fs.readFileSync(path.join(options.projectRoot, 'banner.txt'), 'utf8');
              return {contents: `// ${banner}\n` + new TextDecoder().decode(contents)};
            },
          });
        "#,
      ),
      ("banner.txt", "one"),
    ],
  );

  assert!(project.output("index.js").starts_with("// one\n"));
  assert_eq!(project.change("banner.txt", "two"), REPACKAGED);
  assert!(project.output("index.js").starts_with("// two\n"));
}

#[test]
fn entry_resolvers_generate_outputs_from_the_finished_build() {
  let mut project = Project::with_mode(
    "generated-outputs",
    &["."],
    &[
      (
        ".parcelrc",
        r#"{"extends": "@parcel/config-default", "entryResolvers": ["./entry-resolver.mjs", "..."]}"#,
      ),
      (
        "entry-resolver.mjs",
        r#"
          import {EntryResolver} from '@parcel/plugin';
          import path from 'path';
          export default new EntryResolver({
            resolve({path: dir}) {
              let dist = path.join(dir, 'dist');
              return [
                {
                  filePath: path.join(dir, 'server.js'),
                  distEntry: path.join(dist, 'worker.js'),
                  target: {environment: 'workerd', distDir: dist},
                },
                {
                  filePath: path.join(dir, 'client.js'),
                  distEntry: path.join(dist, 'client.js'),
                  target: {environment: 'browser', distDir: dist, publicUrl: '/'},
                },
              ];
            },
            generateOutputs({entries, bundleGraph, fs}) {
              let [{path: dir, bundle: server}, {bundle: client}] = entries;
              let config = JSON.parse(fs.readFileSync(path.join(dir, 'deploy.config.json'), 'utf8'));
              if (config.fail) {
                throw new Error('Invalid deploy config');
              }
              let names = bundleGraph.getBundles().filter(bundle => bundle.type === 'js').map(bundle => bundle.name).sort();
              let outputs = [{
                filePath: path.join(server.target.distDir, 'deploy.json'),
                contents: JSON.stringify({name: config.name, main: server.name, client: client.name, modules: names}),
              }];
              if (config.redirect) {
                outputs.push({filePath: path.join(dir, '.deploy', 'config.json'), contents: new TextEncoder().encode('{"configPath": "../dist/deploy.json"}')});
              }
              return outputs;
            },
          });
        "#,
      ),
      ("deploy.config.json", r#"{"name": "a", "redirect": true}"#),
      (
        "server.js",
        "export default {fetch: () => new Response('')};",
      ),
      ("client.js", "import('./page.js');"),
      ("page.js", "export const title = 'a';"),
    ],
    BuildMode::Production,
  );
  let deploy = |project: &Project| -> serde_json::Value {
    serde_json::from_str(&project.output("deploy.json")).unwrap()
  };
  let redirect = PathId::new(&project.root.join(".deploy/config.json"));
  let before = deploy(&project);
  assert_eq!(before["name"], "a");
  assert_eq!(before["main"], "worker.js");
  assert_eq!(before["client"], "client.js");
  assert_eq!(
    project.output_fs.read_to_string(redirect).unwrap(),
    r#"{"configPath": "../dist/deploy.json"}"#
  );

  // The page's content hashed name changes, and the generated file lists the new one.
  project.change("page.js", "export const title = 'b';");
  let after = deploy(&project);
  assert_ne!(before["modules"], after["modules"]);
  for name in after["modules"].as_array().unwrap() {
    let path = PathId::new(&project.root.join("dist").join(name.as_str().unwrap()));
    assert!(project.output_fs.read(path).is_ok(), "{after}");
  }

  // A file read through `fs` generates the outputs again, and one no longer generated is deleted.
  assert_eq!(
    project.change("deploy.config.json", r#"{"name": "b"}"#),
    REPACKAGED
  );
  assert_eq!(deploy(&project)["name"], "b");
  assert!(project.output_fs.read(redirect).is_err());

  // An error fails the build.
  let config = PathId::new(&project.root.join("deploy.config.json"));
  project.fs.write(config, br#"{"fail": true}"#).unwrap();
  project.parcel.invalidate(&[config], &[], &[]).unwrap();
  let error = project.parcel.build_with_changes().unwrap_err();
  assert!(
    format!("{error:?}").contains("Invalid deploy config"),
    "{error:?}"
  );
}

#[test]
fn entry_resolvers_generate_outputs_once_for_every_path() {
  let resolver = |name: &str, extension: &str| {
    format!(
      r#"
        import {{EntryResolver}} from '@parcel/plugin';
        import path from 'path';
        export default new EntryResolver({{
          resolve({{path: file}}) {{
            if (!file.endsWith('{extension}')) {{
              return null;
            }}
            // The second path resolves to an entry the first does too.
            let entry = {{filePath: file, target: {{environment: 'node', outputFormat: 'esmodule'}}}};
            return file.endsWith('b.js') ? [entry, {{...entry, filePath: file.replace('b.js', 'a.js')}}] : [entry];
          }},
          generateOutputs({{entries}}) {{
            let [{{bundle}}] = entries;
            return [{{
              filePath: path.join(bundle.target.distDir, '{name}.json'),
              contents: JSON.stringify(entries.map(e => [path.basename(e.path), path.basename(e.bundle.getMainEntry().filePath), e.bundle.name, e.bundle.hasAsset(e.bundle.getMainEntry())])),
            }}];
          }},
        }});
      "#
    )
  };
  // Big enough for the entries to share, so that neither of their bundles contains its own module.
  let shared = format!(
    "import './a.js';\nimport './b.js';\nexport const shared = {:?};\n",
    "shared".repeat(10000)
  );
  let project = Project::with_mode(
    "generated-outputs-paths",
    &["a.js", "b.js", "c.mjs"],
    &[
      (
        ".parcelrc",
        r#"{"extends": "@parcel/config-default", "entryResolvers": ["./unused.mjs", "./js.mjs", "./mjs.mjs"]}"#,
      ),
      ("unused.mjs", &resolver("unused", ".ts")),
      ("js.mjs", &resolver("js", ".js")),
      ("mjs.mjs", &resolver("mjs", ".mjs")),
      (
        "a.js",
        "import {shared} from './shared.js';\nconsole.log('a', shared.length);\n",
      ),
      (
        "b.js",
        "import {shared} from './shared.js';\nconsole.log('b', shared.length);\n",
      ),
      ("c.mjs", "console.log('c');\n"),
      ("shared.js", &shared),
    ],
    BuildMode::Production,
  );
  // Once for each resolver, with the entries of each path in turn.
  let outputs =
    |name: &str| -> serde_json::Value { serde_json::from_str(&project.output(name)).unwrap() };
  assert_eq!(
    outputs("js.json"),
    serde_json::json!([
      ["a.js", "a.js", "a.js", false],
      ["b.js", "b.js", "b.js", false],
      ["b.js", "a.js", "a.js", false]
    ])
  );
  assert_eq!(
    outputs("mjs.json"),
    serde_json::json!([["c.mjs", "c.mjs", "c.mjs", true]])
  );
  // This one resolved nothing, so it has nothing to generate outputs for.
  let unused = PathId::new(&project.root.join("dist/unused.json"));
  assert!(project.output_fs.read(unused).is_err());
}
