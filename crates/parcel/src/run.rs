use std::{
  hash::BuildHasher,
  net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
  process::{Child, Command},
  sync::mpsc::{Receiver, RecvTimeoutError},
  time::{Duration, Instant},
};

use fixedbitset::FixedBitSet;
use parcel_core::{
  AssetType, Bundle, BundleBehavior, BundleFlags, BundleGraph, Environment, OutputFormat, PathId,
};
use parcel_js::hmr::HmrUpdate;
use path_slash::PathExt;
use serde::Serialize;

use crate::server::{HmrServer, RunnerEvent, RunnerMessage};

/// How long a process is given to exit after SIGTERM before it is killed.
#[cfg(unix)]
const STOP_TIMEOUT: Duration = Duration::from_secs(2);
/// How long to wait for a started process to run its entry before updating browsers anyway.
const START_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a process is given to apply an update before it is restarted.
const UPDATE_TIMEOUT: Duration = Duration::from_secs(10);
/// How often to check whether the process exited while waiting for it.
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// The id of the running process, for the signal handler to stop. 0 when there is none.
#[cfg(unix)]
static CHILD_PID: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// Stops the running process when Parcel is terminated by a signal, which skips `Drop`. Otherwise
/// it would keep running (and holding its server's port) after Parcel exits, e.g. when a process
/// manager sends SIGTERM or the terminal closes. Ctrl+C reaches both processes on its own.
#[cfg(unix)]
fn install_signal_handlers() {
  extern "C" fn handle(signal: libc::c_int) {
    let pid = CHILD_PID.load(std::sync::atomic::Ordering::SeqCst);
    unsafe {
      if pid > 0 {
        libc::kill(pid, libc::SIGTERM);
      }
      // Then exit the way the signal would have, so the exit status still reports it.
      libc::signal(signal, libc::SIG_DFL);
      libc::raise(signal);
    }
  }

  static INSTALL: std::sync::Once = std::sync::Once::new();
  INSTALL.call_once(|| {
    for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
      unsafe {
        libc::signal(
          signal,
          handle as extern "C" fn(libc::c_int) as libc::sighandler_t,
        )
      };
    }
  });
}

/// Runs workerd targets with wrangler's local dev server: see the script.
const WORKERD_HOST: &str = include_str!("workerd-host.mjs");

/// What `parcel run` runs: a server entry bundle, with the environment its target runs in.
#[derive(Clone, PartialEq, Debug)]
pub struct RunEntry {
  pub path: PathId,
  pub dist_dir: PathId,
  pub environment: Environment,
  /// For workerd, the modules it can load.
  modules: WorkerModules,
}

/// The JS files in the entry's dist dir that can run in workerd, relative to it, by module format.
/// It has to be told what they are, as it can't read files itself. Files for browsers are left out.
#[derive(Clone, PartialEq, Debug, Default, Serialize)]
struct WorkerModules {
  esm: Vec<String>,
  cjs: Vec<String>,
}

impl WorkerModules {
  fn new(bundle_graph: &BundleGraph, entry: &Bundle) -> Self {
    let mut modules = WorkerModules::default();
    let dist_dir = entry.target.dist_dir.to_path_buf();
    for bundle in &bundle_graph.bundles {
      if bundle.ty != AssetType::Js
        || bundle.bundle_behavior == BundleBehavior::Inline
        || !bundle.target.environment.runs_in(Environment::Workerd)
      {
        continue;
      }
      let path = bundle.dist_path().to_path_buf();
      if let Ok(path) = path.strip_prefix(&dist_dir) {
        let path = path.to_slash_lossy();
        match bundle.target.output_format {
          OutputFormat::Commonjs => modules.cjs.push(path),
          _ => modules.esm.push(path),
        }
      }
    }
    // The order of bundles can change between builds.
    modules.esm.sort_unstable();
    modules.cjs.sort_unstable();
    modules
  }
}

impl RunEntry {
  /// The entry bundle at index `entry`.
  pub fn new(bundle_graph: &BundleGraph, entry: usize) -> Self {
    let bundle = &bundle_graph.bundles[entry];
    RunEntry {
      modules: if bundle.target.environment == Environment::Workerd {
        WorkerModules::new(bundle_graph, bundle)
      } else {
        WorkerModules::default()
      },
      path: bundle.dist_path(),
      dist_dir: bundle.target.dist_dir.clone(),
      environment: bundle.target.environment,
    }
  }
}

/// Runs the server entry of a build in its target's environment. With HMR, updates are applied to
/// the running process, which is restarted when it doesn't accept them. Otherwise it is restarted
/// whenever code it runs changes.
pub struct Runner {
  child: Option<Child>,
  hmr: Option<RunnerHmr>,
  /// The modules the running process was started with.
  modules: WorkerModules,
  /// The NODE_ENV the build used, which may be a default the parent process doesn't have.
  node_env: Option<String>,
}

/// Where the process connects to, and the token identifying the current one.
struct RunnerHmr {
  server: HmrServer,
  events: Receiver<RunnerEvent>,
  address: SocketAddr,
  token: String,
}

impl Runner {
  pub fn new(
    hmr: Option<(HmrServer, SocketAddr, Receiver<RunnerEvent>)>,
    node_env: Option<String>,
  ) -> Self {
    #[cfg(unix)]
    install_signal_handlers();
    Runner {
      child: None,
      modules: WorkerModules::default(),
      node_env,
      hmr: hmr.map(|(server, address, events)| {
        // The process connects locally even when the server listens on all interfaces.
        let ip = match address.ip() {
          IpAddr::V4(ip) if ip.is_unspecified() => IpAddr::V4(Ipv4Addr::LOCALHOST),
          IpAddr::V6(ip) if ip.is_unspecified() => IpAddr::V6(Ipv6Addr::LOCALHOST),
          ip => ip,
        };
        RunnerHmr {
          server,
          events,
          address: SocketAddr::new(ip, address.port()),
          token: String::new(),
        }
      }),
    }
  }

  /// Starts `entry`, stopping the running process first. With HMR, waits until the new process
  /// has run its entry, so that pages reloaded afterwards reach it.
  pub fn restart(&mut self, entry: &RunEntry) {
    self.stop();
    self.modules = entry.modules.clone();
    if let Some(hmr) = &mut self.hmr {
      hmr.token = format!(
        "{:016x}",
        std::collections::hash_map::RandomState::new().hash_one(std::time::SystemTime::now())
      );
    }
    let mut command = self.command(entry);
    match command.spawn() {
      Ok(child) => {
        #[cfg(unix)]
        CHILD_PID.store(child.id() as i32, std::sync::atomic::Ordering::SeqCst);
        self.child = Some(child);
      }
      Err(err) => {
        eprintln!(
          "Could not start {}: {err}",
          command.get_program().to_string_lossy()
        );
        return;
      }
    }

    self.wait_for(&[RunnerMessage::Ready], START_TIMEOUT);
  }

  /// The command that runs `entry`. The process inherits Parcel's environment, as if it was run
  /// in its environment directly.
  fn command(&self, entry: &RunEntry) -> Command {
    let path = entry.path.to_path_buf();
    let mut command = match entry.environment {
      Environment::Bun => {
        let mut command = Command::new("bun");
        command.arg(&path);
        command
      }
      Environment::Deno => {
        let mut command = Command::new("deno");
        command.args(["run", "--allow-all"]).arg(&path);
        command
      }
      // Code in workerd can't connect to Parcel, so a Node process that runs it does.
      Environment::Workerd => {
        let mut command = Command::new("node");
        command
          .args(["--input-type=module", "--eval", WORKERD_HOST])
          .arg(&path)
          .arg(entry.dist_dir.to_path_buf())
          .arg(serde_json::to_string(&entry.modules).unwrap());
        command
      }
      _ => {
        let mut command = Command::new("node");
        command.arg("--enable-source-maps").arg(&path);
        command
      }
    };
    if let Some(node_env) = &self.node_env {
      command.env("NODE_ENV", node_env);
    }
    if let Some(hmr) = &self.hmr {
      // The runtime connects to this instead of the HMR server browsers use, and its token tells
      // the server which process is on the other end.
      command.env(
        "PARCEL_HMR_URL",
        format!("ws://{}/?token={}", hmr.address, hmr.token),
      );
    }
    command
  }

  /// Applies `update` to the running process, and restarts it with `entry` if the process doesn't
  /// accept it. Returns once the process is running the new code.
  pub fn update(&mut self, entry: &RunEntry, update: &HmrUpdate) {
    // workerd's host reloads the worker in place, without restarting wrangler, unless its modules
    // aren't those it was started with.
    let sent = (matches!(update, HmrUpdate::Update { .. })
      || entry.environment == Environment::Workerd)
      && entry.modules == self.modules
      && self
        .hmr
        .as_ref()
        .is_some_and(|hmr| hmr.server.send_to_runner(&hmr.token, update));
    let applied = sent
      && self.wait_for(
        &[
          RunnerMessage::Updated,
          RunnerMessage::Restart,
          RunnerMessage::Disconnected,
        ],
        UPDATE_TIMEOUT,
      ) == Some(RunnerMessage::Updated);
    if !applied {
      self.restart(entry);
    }
  }

  /// Waits for one of `messages` from the current process. Returns `None` on timeout, or if the
  /// process exits first.
  fn wait_for(&mut self, messages: &[RunnerMessage], timeout: Duration) -> Option<RunnerMessage> {
    let hmr = self.hmr.as_ref()?;
    let deadline = Instant::now() + timeout;
    loop {
      let remaining = deadline.saturating_duration_since(Instant::now());
      if remaining.is_zero() {
        return None;
      }
      match hmr.events.recv_timeout(remaining.min(POLL_INTERVAL)) {
        Ok(event) if event.token == hmr.token && messages.contains(&event.message) => {
          return Some(event.message);
        }
        Ok(_) => {}
        Err(RecvTimeoutError::Timeout) => {
          let exited = self
            .child
            .as_mut()
            .is_none_or(|child| !matches!(child.try_wait(), Ok(None)));
          if exited {
            return None;
          }
        }
        Err(RecvTimeoutError::Disconnected) => return None,
      }
    }
  }

  pub fn stop(&mut self) {
    let Some(mut child) = self.child.take() else {
      return;
    };
    #[cfg(unix)]
    CHILD_PID.store(0, std::sync::atomic::Ordering::SeqCst);
    if let Ok(Some(_)) = child.try_wait() {
      return;
    }

    // Let the process shut down cleanly (e.g. close its server so the port is free for the next
    // one), but don't wait forever on one that ignores SIGTERM.
    #[cfg(unix)]
    {
      unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
      let start = Instant::now();
      while start.elapsed() < STOP_TIMEOUT {
        if let Ok(Some(_)) = child.try_wait() {
          return;
        }
        std::thread::sleep(Duration::from_millis(10));
      }
    }
    let _ = child.kill();
    let _ = child.wait();
  }
}

impl Drop for Runner {
  fn drop(&mut self) {
    self.stop();
  }
}

/// The index of the bundle `parcel run` executes.
pub fn server_entry(bundle_graph: &BundleGraph) -> Option<usize> {
  bundle_graph.bundles.iter().position(|b| {
    b.flags.contains(BundleFlags::ENTRY) && b.ty == AssetType::Js && b.target.environment.is_node()
  })
}

/// The assets the process running `entry` may load: those in the entry and the JS bundles in its
/// execution context, including client code it renders on the server.
pub fn entry_context_assets(bundle_graph: &BundleGraph, entry: usize) -> FixedBitSet {
  let mut assets = FixedBitSet::with_capacity(bundle_graph.asset_graph.assets.len());
  let closure = bundle_graph.context_closure(&bundle_graph.bundles[entry]);
  for &index in std::iter::once(&entry).chain(closure) {
    let bundle = &bundle_graph.bundles[index];
    if bundle.ty == AssetType::Js {
      assets.extend(bundle.assets.iter().map(|asset| asset.index()));
    }
  }
  assets
}

#[cfg(test)]
mod tests {
  use std::{ffi::OsStr, path::Path, sync::Arc};

  use parcel_core::{BuildMode, BuildOptions, FileSystem, HmrOptions, LogLevel, MemoryFileSystem};

  use super::*;

  fn entry(environment: Environment) -> RunEntry {
    RunEntry {
      path: PathId::new(Path::new("/dist/index.js")),
      dist_dir: PathId::new(Path::new("/dist")),
      environment,
      modules: WorkerModules {
        esm: vec!["index.js".into()],
        cjs: vec![],
      },
    }
  }

  #[test]
  fn command_sets_build_node_env() {
    let runner = Runner::new(None, Some("development".into()));
    let command = runner.command(&entry(Environment::Node));
    let envs: Vec<_> = command.get_envs().collect();
    assert_eq!(
      envs,
      vec![(OsStr::new("NODE_ENV"), Some(OsStr::new("development")))]
    );
  }

  #[test]
  fn command_runs_the_entry_with_its_runtime() {
    let runner = Runner::new(None, None);
    let command = |environment| {
      let command = runner.command(&entry(environment));
      let mut args = vec![command.get_program().to_string_lossy().into_owned()];
      args.extend(
        command
          .get_args()
          .map(|arg| arg.to_string_lossy().into_owned()),
      );
      args
    };
    // As the command gets them, e.g. with a drive on Windows.
    let entry = entry(Environment::Node);
    let arg = |path: PathId| path.to_path_buf().to_string_lossy().into_owned();
    let index = arg(entry.path);
    assert_eq!(
      command(Environment::Node),
      ["node", "--enable-source-maps", &index]
    );
    assert_eq!(command(Environment::Bun), ["bun", &index]);
    assert_eq!(
      command(Environment::Deno),
      ["deno", "run", "--allow-all", &index]
    );
    let workerd = command(Environment::Workerd);
    assert_eq!(workerd[..3], ["node", "--input-type=module", "--eval"]);
    assert_eq!(
      workerd[4..],
      [
        index,
        arg(entry.dist_dir),
        r#"{"esm":["index.js"],"cjs":[]}"#.into()
      ]
    );
  }

  #[test]
  fn workers_only_load_modules_that_run_in_workerd() {
    let fs = MemoryFileSystem::new();
    let path = |path: &str| {
      PathId::new(
        &std::env::temp_dir()
          .join("parcel-worker-modules")
          .join(path),
      )
    };
    fs.create_dir_all(path("")).unwrap();
    for (file, code) in [
      (
        "package.json",
        r#"{"targets": {"worker": {"context": "workerd", "environments": {"browser": {"distDir": "dist/client"}}}}}"#,
      ),
      (
        "worker.js",
        "import client from './client.js' with {type: 'url', env: 'browser'};
        export const load = () => import('./lazy.js');
        console.log(client);",
      ),
      ("lazy.js", "export const lazy = 'lazy';"),
      ("client.js", "import('./client-lazy.js');"),
      ("client-lazy.js", "console.log('client lazy');"),
    ] {
      fs.write(path(file), code.as_bytes()).unwrap();
    }
    let fs = Arc::new(fs);
    let graph = crate::build(
      &vec!["worker.js".into()],
      BuildOptions {
        cwd: path(""),
        input_fs: fs.clone(),
        output_fs: fs.clone(),
        config: None,
        mode: BuildMode::Development,
        optimize: None,
        content_hash: None,
        env: Default::default(),
        log_level: LogLevel::Error,
        source_map: None,
        dist_dir: None,
        public_url: Default::default(),
        hmr: Some(HmrOptions {
          host: "localhost".into(),
          port: 1234,
        }),
        reporters: Vec::new(),
      },
    )
    .unwrap();

    let entry = RunEntry::new(&graph, server_entry(&graph).unwrap());
    let [lazy, worker] = &entry.modules.esm[..] else {
      panic!("expected two modules, got {:?}", entry.modules);
    };
    assert!(lazy.starts_with("server/lazy"), "{lazy}");
    assert_eq!(worker, "worker.js");
    assert!(entry.modules.cjs.is_empty());

    // Only workers with the `nodejs_compat` flag support Node's modules.
    let code = String::from_utf8(fs.read(entry.path).unwrap()).unwrap();
    assert!(!code.contains("node:"), "{code}");
  }
}
