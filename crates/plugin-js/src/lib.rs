use std::{
  borrow::Cow,
  cell::{Cell, RefCell},
  collections::HashMap,
  path::Path,
  ptr::NonNull,
  rc::Rc,
  sync::Arc,
};

use parcel_core::{
  CodeFrame, CodeHighlight, Diagnostic, DiagnosticList, Environment, FileSystem, Location, PathId,
  SourceUrl,
};
use rquickjs::{
  Coerced, Context, Ctx, Function, Object, Persistent, Runtime, Value, class::JsClass,
  function::This, object::Accessor,
};

use crate::fs::{FileSystemData, OutputFileSystemData};
pub use crate::{cjs::CjsLoader, esm::create_esm_loader, macros::call_macro};
pub use plugin::JsPlugin;

mod buffer;
mod bytecode;
mod cjs;
mod console;
mod crypto;
mod diagnostic;
mod encoding;
mod esm;
mod fs;
mod macros;
mod path;
mod plugin;
mod process;
mod structured_clone;
mod transpile;
mod url;
mod url_search_params;
mod vm;
mod zlib;

pub struct JsEnv {
  pub context: Context,
  /// The file system modules and `fs` calls read through.
  fs: Arc<dyn FileSystem>,
  rejected_promises: Rc<RefCell<HashMap<Persistent<Value<'static>>, Persistent<Value<'static>>>>>,
  /// The context while `with` runs, for calls back into JS from Rust code it called.
  entered: Cell<Option<NonNull<rquickjs::qjs::JSContext>>>,
}

/// How many runtimes, each for a different file system, a thread keeps. More than one, so that
/// two `Parcel`s in one process don't each reload every plugin whenever a thread switches between
/// them.
const RUNTIMES_PER_THREAD: usize = 2;

thread_local! {
  /// The most recently used first.
  static JS_ENV: RefCell<Vec<JsEnv>> = const { RefCell::new(Vec::new()) };
  static DELIVERING_CONSOLE_LOGS: Cell<bool> = const { Cell::new(false) };
}

/// Runs `f` in this thread's JS runtime for `fs`.
///
/// A runtime caches modules and whatever state they derive from what they read, so it is tied to
/// the file system it reads through: callers pass the same `fs` for as long as that state is valid
/// (e.g. `ParcelOptions::plugin_fs` for a `Parcel`'s lifetime), and a different one gets its own
/// runtime. The thread keeps the [`RUNTIMES_PER_THREAD`] most recently used.
pub fn with_js_env<F, R>(
  fs: Arc<dyn FileSystem>,
  env_vars: &HashMap<String, String>,
  cwd: PathId,
  f: F,
) -> Result<R, DiagnosticList>
where
  F: FnOnce(&Ctx) -> rquickjs::Result<R>,
{
  // QuickJS throws a RangeError once JS uses `JS_MAX_STACK_SIZE` of the native stack, but the
  // threads plugins run on may have less (Rayon's have 2 MB by default), so deep recursion, e.g. a
  // compiler walking a large syntax tree, would overflow the thread's stack and abort the process.
  // Run on a larger stack when there's less left than QuickJS may use. Calls back from running JS
  // stay on its stack.
  let entered = JS_ENV.with(|cell| cell.borrow().iter().any(|env| env.entered.get().is_some()));
  if entered {
    return with_js_env_on_stack(fs, env_vars, cwd, f);
  }
  stacker::maybe_grow(
    JS_MAX_STACK_SIZE + 1024 * 1024,
    JS_MAX_STACK_SIZE * 2,
    || {
      with_js_env_on_stack(fs, env_vars, cwd, |ctx| {
        // QuickJS measures the stack JS uses from where it was last entered, which may have been on
        // another stack.
        unsafe {
          rquickjs::qjs::JS_UpdateStackTop(rquickjs::qjs::JS_GetRuntime(ctx.as_raw().as_ptr()))
        };
        f(ctx)
      })
    },
  )
}

/// The native stack JS may use before QuickJS throws a RangeError (see `with_js_env`).
const JS_MAX_STACK_SIZE: usize = 10 * 1024 * 1024;

fn with_js_env_on_stack<F, R>(
  fs: Arc<dyn FileSystem>,
  env_vars: &HashMap<String, String>,
  cwd: PathId,
  f: F,
) -> Result<R, DiagnosticList>
where
  F: FnOnce(&Ctx) -> rquickjs::Result<R>,
{
  JS_ENV.with(|cell| {
    let same_fs = |env: &JsEnv| std::ptr::addr_eq(Arc::as_ptr(&env.fs), Arc::as_ptr(&fs));

    // Called back from JS that is already running in this thread's runtime, e.g. a JS
    // transformer's `resolve` running a JS resolver. The runtime is locked by that call, so this
    // one runs within it.
    if let Some(env) = cell.borrow().iter().find(|env| env.entered.get().is_some()) {
      if !same_fs(env) {
        return Err(DiagnosticList::from(Diagnostic::from_message(
          "A JS plugin can't run with a different file system while another JS plugin is running"
            .into(),
        )));
      }
      return env.reenter(f);
    }

    {
      let mut envs = cell.borrow_mut();

      // A runtime holds its `fs`, so the address can't be reused by another file system.
      match envs.iter().position(same_fs) {
        Some(index) => envs[..=index].rotate_right(1),
        None => {
          // Drop the least recently used runtime before creating its replacement.
          envs.truncate(RUNTIMES_PER_THREAD - 1);
          let new_env = create_runtime(fs.clone(), env_vars, cwd, Environment::Node)
            .map_err(|e| DiagnosticList::from(Diagnostic::from_message(e.to_string())))?;
          envs.insert(0, new_env);
        }
      }
    }

    // Only borrowed shared, so calls back into JS can borrow it too.
    cell.borrow()[0].with(f)
  })
}

pub(crate) fn with_plugin_env<F, R>(
  options: &parcel_core::ParcelOptions,
  f: F,
) -> Result<R, DiagnosticList>
where
  F: FnOnce(&Ctx) -> rquickjs::Result<R>,
{
  with_named_plugin_env(options, None, f)
}

/// Runs a call into the plugin named `origin` (as in .parcelrc). Diagnostics it throws are
/// attributed to it, unless they name their own origin.
pub(crate) fn with_named_plugin_env<F, R>(
  options: &parcel_core::ParcelOptions,
  origin: Option<&str>,
  f: F,
) -> Result<R, DiagnosticList>
where
  F: FnOnce(&Ctx) -> rquickjs::Result<R>,
{
  let logs = Rc::new(RefCell::new(Vec::new()));
  let result = with_js_env(options.plugin_fs(), &options.env, options.cwd, |ctx| {
    let outer = ctx.store_userdata(console::ConsoleLogs(logs.clone()))?;
    let outer_output_fs = ctx.store_userdata(OutputFileSystemData(options.output_fs.clone()))?;
    let result = f(ctx);
    ctx.remove_userdata::<console::ConsoleLogs>()?;
    ctx.remove_userdata::<OutputFileSystemData>()?;
    // Called back from another plugin's JS: restore its output file system.
    if let Some(outer_output_fs) = outer_output_fs {
      ctx.store_userdata(*outer_output_fs)?;
    }
    // Called back from another plugin's JS: its call delivers these, in order, once JS returns.
    if let Some(outer) = outer {
      outer
        .0
        .borrow_mut()
        .extend(logs.borrow_mut().drain(..).map(|(level, log)| {
          let log = match (log, origin) {
            (console::ConsoleLog::Diagnostics(diagnostics), Some(origin)) => {
              console::ConsoleLog::Diagnostics(with_origin(DiagnosticList(diagnostics), origin).0)
            }
            (log, _) => log,
          };
          (level, log)
        }));
      ctx.store_userdata(*outer)?;
    }
    result
  });

  // Rust reporters may themselves run JS. Deliver after releasing JS_ENV's
  // borrow, and suppress console output produced while delivering log events
  // so a reporter that logs an event cannot recursively report itself.
  DELIVERING_CONSOLE_LOGS.with(|delivering| {
    if delivering.replace(true) {
      return;
    }
    struct Reset<'a>(&'a Cell<bool>);
    impl Drop for Reset<'_> {
      fn drop(&mut self) {
        self.0.set(false);
      }
    }
    let _reset = Reset(delivering);
    for (level, log) in logs.borrow_mut().drain(..) {
      match log {
        console::ConsoleLog::Text(message) => options.log(level, message),
        console::ConsoleLog::Diagnostics(diagnostics) => {
          let diagnostics = match origin {
            Some(origin) => with_origin(DiagnosticList(diagnostics), origin).0,
            None => diagnostics,
          };
          options.log_diagnostics(level, &diagnostics);
        }
      }
    }
  });
  result.map_err(|diagnostics| match origin {
    Some(origin) => with_origin(diagnostics, origin),
    None => diagnostics,
  })
}

/// Attributes diagnostics without an origin to `origin`.
pub(crate) fn with_origin(mut diagnostics: DiagnosticList, origin: &str) -> DiagnosticList {
  for diagnostic in &mut diagnostics.0 {
    diagnostic.origin.get_or_insert_with(|| origin.to_owned());
  }
  diagnostics
}

impl JsEnv {
  pub fn with<F, R>(&self, f: F) -> Result<R, DiagnosticList>
  where
    F: FnOnce(&Ctx) -> rquickjs::Result<R>,
  {
    self.context.with(|ctx| {
      struct Exit<'a>(&'a Cell<Option<NonNull<rquickjs::qjs::JSContext>>>);
      impl Drop for Exit<'_> {
        fn drop(&mut self) {
          self.0.set(None);
        }
      }
      self.entered.set(Some(ctx.as_raw()));
      let _exit = Exit(&self.entered);

      f(&ctx)
        .map_err(|e| {
          let mut diagnostics = call_error_to_diagnostics(&ctx, e);
          diagnostics.extend(collect_rejected_promises(&ctx, self));
          DiagnosticList(diagnostics)
        })
        .and_then(|result| {
          let diagnostics = collect_rejected_promises(&ctx, self);
          if !diagnostics.is_empty() {
            return Err(DiagnosticList(diagnostics));
          }
          Ok(result)
        })
    })
  }

  /// Runs `f` within the call to `with` that is already running.
  fn reenter<F, R>(&self, f: F) -> Result<R, DiagnosticList>
  where
    F: FnOnce(&Ctx) -> rquickjs::Result<R>,
  {
    // SAFETY: `with` holds the runtime's lock further up this thread's stack, and the context
    // outlives it.
    let ctx = unsafe { Ctx::from_raw(self.entered.get().unwrap()) };
    // Unhandled rejections are left for the outer call to report: one of its promises may only
    // be handled once this returns.
    f(&ctx).map_err(|e| DiagnosticList(call_error_to_diagnostics(&ctx, e)))
  }
}

fn call_error_to_diagnostics(ctx: &Ctx, e: rquickjs::Error) -> Vec<Diagnostic> {
  if matches!(e, rquickjs::Error::Exception) {
    error_to_diagnostics(ctx.catch())
  } else {
    vec![Diagnostic {
      origin: None,
      message: e.to_string(),
      code_frames: Vec::new(),
      documentation_url: None,
      hints: Vec::new(),
      severity: parcel_core::DiagnosticSeverity::Error,
    }]
  }
}

impl Drop for JsEnv {
  fn drop(&mut self) {
    self.context.with(|ctx| {
      drop(collect_rejected_promises(&ctx, self));
    });
  }
}

pub fn create_runtime(
  fs: Arc<dyn FileSystem>,
  env_vars: &HashMap<String, String>,
  cwd: PathId,
  environment: Environment,
) -> rquickjs::Result<JsEnv> {
  let runtime = Runtime::new()?;
  let ctx = Context::full(&runtime)?;
  let rejected_promises = Rc::new(RefCell::new(HashMap::new()));
  let env = JsEnv {
    context: ctx,
    fs: fs.clone(),
    rejected_promises: rejected_promises.clone(),
    entered: Cell::new(None),
  };

  let (resolver, loader) = create_esm_loader(PathId::root(), fs.clone(), environment);
  runtime.set_loader(resolver, loader);
  runtime.set_max_stack_size(JS_MAX_STACK_SIZE);
  runtime.set_host_promise_rejection_tracker(Some(Box::new(
    move |ctx, promise, reason, handled| {
      let persistent = Persistent::save(&ctx, promise);
      if !handled {
        rejected_promises
          .borrow_mut()
          .insert(persistent, Persistent::save(&ctx, reason));
      } else {
        if let Some(value) = rejected_promises.borrow_mut().remove(&persistent) {
          drop(value.restore(&ctx));
        }
        drop(persistent.restore(&ctx));
      }
    },
  )));

  env.context.with(|ctx| -> rquickjs::Result<()> {
    ctx.store_userdata(CjsLoader::new(PathId::root(), fs.clone()))?;
    ctx.store_userdata(FileSystemData(fs))?;

    let global = ctx.globals();
    let console = console::Console::create(&ctx)?;
    global.set("console", console)?;

    global.set("TextDecoder", encoding::TextDecoder::constructor(&ctx))?;
    global.set("TextEncoder", encoding::TextEncoder::constructor(&ctx))?;
    global.set("URL", url::URL::constructor(&ctx))?;
    global.set(
      "URLSearchParams",
      url_search_params::URLSearchParams::constructor(&ctx),
    )?;

    global.set("atob", Function::new(ctx.clone(), encoding::atob)?)?;
    global.set("btoa", Function::new(ctx.clone(), encoding::btoa)?)?;
    global.set(
      "structuredClone",
      Function::new(ctx.clone(), structured_clone::structured_clone)?,
    )?;
    global.set("crypto", crypto::webcrypto_module(&ctx)?)?;

    if environment != Environment::Browser {
      let req = Function::new(ctx.clone(), cjs::require)?;
      req.prop("cache", Object::new(ctx.clone()))?;
      req.prop("resolve", Function::new(ctx.clone(), cjs::require_resolve)?)?;
      global.prop("require", req)?;

      global.prop("__dirname", Accessor::new(fs::get_dirname, || {}))?;
      global.prop("__filename", Accessor::new(fs::get_filename, || {}))?;
      global.set(
        "process",
        process::Process::new(ctx.clone(), env_vars, cwd)?,
      )?;
      global.set("global", global.clone())?;

      let cjs = ctx.userdata::<CjsLoader>().unwrap();
      if let Some(buffer) = cjs
        .resolve(&ctx, "", "buffer")
        .and_then(|resolved| cjs.load(&ctx, &resolved))?
        .into_object()
      {
        let buffer: Object = buffer.get("Buffer")?;
        global.set("Buffer", buffer)?;
      }
    }

    Ok(())
  })?;

  Ok(env)
}

/// Converts a thrown value: the diagnostics of a `Diagnostic` from `@parcel/plugin`, or one for
/// any other error.
fn error_to_diagnostics<'js>(e: Value<'js>) -> Vec<Diagnostic> {
  diagnostic::diagnostics_from_js(&e.ctx().clone(), &e, parcel_core::DiagnosticSeverity::Error)
    .unwrap_or_else(|| vec![error_to_diagnostic(e)])
}

fn error_to_diagnostic<'js>(e: Value<'js>) -> Diagnostic {
  let object = e.as_object();
  let mut stack = None;
  let message = if let Some(exception) = e.as_exception() {
    let message = exception.message().unwrap_or_else(|| exception.to_string());
    stack = exception.stack();
    message
  } else if let Some(message) = e.as_string() {
    message.to_string().unwrap_or_else(|e| e.to_string())
  } else if let Some(object) = object {
    stack = object_string(object, "stack");
    object_string(object, "message").unwrap_or_else(|| "Unknown error".into())
  } else {
    "Unknown error".into()
  };

  let location = object
    .and_then(object_location)
    .or_else(|| stack.as_deref().and_then(stack_location))
    // Code evaluated from a string (e.g. by `vm`) is named like `eval_script`
    // or `evalmachine.<anonymous>`, which isn't a file to point at.
    .filter(|(file, _, _)| Path::new(file).is_absolute());

  Diagnostic {
    origin: None,
    message,
    code_frames: if let Some((file, line, column)) = location {
      vec![CodeFrame {
        url: Some(SourceUrl::from_path(&PathId::new(Path::new(&file)))),
        code: None,
        language: None,
        code_highlights: vec![CodeHighlight {
          message: None,
          start: Location { line, column },
          end: Location { line, column },
        }],
      }]
    } else {
      Vec::new()
    },
    documentation_url: None,
    hints: Vec::new(),
    severity: parcel_core::DiagnosticSeverity::Error,
  }
}

fn object_string(object: &Object, property: &str) -> Option<String> {
  object
    .get::<_, Option<Coerced<String>>>(property)
    .ok()
    .flatten()
    .map(|value| value.0)
}

fn object_location(object: &Object) -> Option<(String, u32, u32)> {
  let file = object_string(object, "filename").or_else(|| object_string(object, "fileName"))?;
  let line = object.get::<_, Option<u32>>("line").ok().flatten()?;
  let column = object.get::<_, Option<u32>>("column").ok().flatten()?;
  Some((file, line, column))
}

fn stack_location(stack: &str) -> Option<(String, u32, u32)> {
  let mut frame = stack.split('\n').next()?;
  if frame.ends_with(')') {
    frame = &frame[0..frame.len() - 1];
  }

  let column_pos = frame.rfind(':')?;
  let column = frame[column_pos + 1..].parse().ok()?;
  frame = &frame[0..column_pos];

  let line_pos = frame.rfind(':')?;
  let line = frame[line_pos + 1..].parse().ok()?;
  frame = &frame[0..line_pos];

  let file_pos = frame.find('(')?;
  Some((frame[file_pos + 1..].to_string(), line, column))
}

fn collect_rejected_promises(ctx: &Ctx, env: &JsEnv) -> Vec<Diagnostic> {
  let mut rejected_promises = env.rejected_promises.borrow_mut();
  if !rejected_promises.is_empty() {
    rejected_promises
      .drain()
      .flat_map(|(promise, reason)| {
        drop(promise.restore(&ctx));
        let reason = reason.restore(&ctx).unwrap();
        error_to_diagnostics(reason)
      })
      .collect()
  } else {
    Vec::new()
  }
}

pub fn await_promise<'a, 'js>(ctx: &'a Ctx<'js>, res: Value<'js>) -> rquickjs::Result<Value<'js>> {
  if let Some(promise) = res.as_promise() {
    let result = Rc::new(RefCell::new(None));
    let resolved_result = result.clone();
    let resolved = Function::new(ctx.clone(), move |value: Value<'js>| {
      *resolved_result.borrow_mut() = Some(Ok(value));
    })?;
    let rejected_result = result.clone();
    let rejected = Function::new(ctx.clone(), move |reason: Value<'js>| {
      *rejected_result.borrow_mut() = Some(Err(reason));
    })?;

    promise
      .then()?
      .call::<_, ()>((This(promise.clone()), resolved, rejected))?;

    loop {
      if let Some(result) = result.borrow_mut().take() {
        return match result {
          Ok(value) => Ok(value),
          Err(reason) => Err(ctx.throw(reason)),
        };
      }

      if !ctx.execute_pending_job() {
        if ctx.has_exception() {
          let err = ctx.catch();
          return Err(ctx.throw(err));
        }
        // No jobs are left to settle it, and nothing else can: there is no event loop.
        let error = rquickjs::Exception::from_message(
          ctx.clone(),
          "The plugin's promise never settled. Timers and I/O callbacks aren't available to plugins, so only promises that other promises settle can be awaited.",
        )?;
        return Err(ctx.throw(error.into_value()));
      }
    }
  }

  Ok(res)
}

pub fn require_module<'js>(ctx: &Ctx<'js>, path: &str) -> rquickjs::Result<Value<'js>> {
  let cjs = ctx.userdata::<CjsLoader>().unwrap();
  cjs.load(&ctx, path)
}

pub fn require_source<'js>(
  ctx: &Ctx<'js>,
  path: &str,
  source: &str,
) -> rquickjs::Result<Value<'js>> {
  let cjs = ctx.userdata::<CjsLoader>().unwrap();
  cjs.load_source(&ctx, path, Cow::Borrowed(source))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn converts_error_like_objects_to_diagnostics() {
    let runtime = Runtime::new().unwrap();
    let context = Context::full(&runtime).unwrap();

    context.with(|ctx| {
      let error = ctx
        .eval::<Value, _>(
          r#"({
            message: 42,
            filename: "__FIXTURE_TMP__/source.less",
            line: 3,
            column: 7,
            stack: "    at fallback (__FIXTURE_TMP__/fallback.js:10:20)"
          })"#
            .replace(
              "__FIXTURE_TMP__",
              if cfg!(windows) { "C:/tmp" } else { "/tmp" },
            ),
        )
        .unwrap();
      let diagnostic = error_to_diagnostic(error);

      assert_eq!(diagnostic.message, "42");
      assert_location(&diagnostic, "/tmp/source.less", 3, 7);
    });
  }

  #[test]
  fn ignores_locations_that_are_not_files() {
    let runtime = Runtime::new().unwrap();
    let context = Context::full(&runtime).unwrap();

    context.with(|ctx| {
      let error = ctx
        .eval::<Value, _>(
          r#"({
            message: "failed",
            stack: "    at <anonymous> (eval_script:43:24)"
          })"#
            .replace(
              "__FIXTURE_TMP__",
              if cfg!(windows) { "C:/tmp" } else { "/tmp" },
            ),
        )
        .unwrap();
      let diagnostic = error_to_diagnostic(error);

      assert_eq!(diagnostic.message, "failed");
      assert!(diagnostic.code_frames.is_empty());
      // Reporting used to panic resolving the relative path.
      diagnostic.report(&mut Vec::new()).unwrap();
    });
  }

  #[test]
  fn falls_back_to_stack_locations_for_error_like_objects() {
    let runtime = Runtime::new().unwrap();
    let context = Context::full(&runtime).unwrap();

    context.with(|ctx| {
      let error = ctx
        .eval::<Value, _>(
          r#"({
            message: "failed",
            stack: "    at transform (__FIXTURE_TMP__/plugin.js:12:8)"
          })"#
            .replace(
              "__FIXTURE_TMP__",
              if cfg!(windows) { "C:/tmp" } else { "/tmp" },
            ),
        )
        .unwrap();
      let diagnostic = error_to_diagnostic(error);

      assert_eq!(diagnostic.message, "failed");
      assert_location(&diagnostic, "/tmp/plugin.js", 12, 8);
    });
  }

  #[test]
  fn converts_native_errors_to_diagnostics() {
    let runtime = Runtime::new().unwrap();
    let context = Context::full(&runtime).unwrap();

    context.with(|ctx| {
      let error = ctx.eval::<Value, _>("new Error('failed')").unwrap();
      let diagnostic = error_to_diagnostic(error);

      assert_eq!(diagnostic.message, "failed");
    });
  }

  #[test]
  fn awaited_rejections_are_not_reported_as_unhandled() {
    let env = promise_env();
    let diagnostics = env
      .with(|ctx| {
        let promise = ctx.eval::<Value, _>("Promise.reject({message: 'failed'})")?;
        await_promise(ctx, promise)?;
        Ok(())
      })
      .unwrap_err();

    assert_eq!(diagnostics.0.len(), 1);
    assert_eq!(diagnostics.0[0].message, "failed");
  }

  #[test]
  fn unhandled_rejections_are_still_reported() {
    let env = promise_env();
    let diagnostics = env
      .with(|ctx| {
        ctx.eval::<Value, _>("Promise.reject({message: 'unhandled'})")?;
        while ctx.execute_pending_job() {}
        Ok(())
      })
      .unwrap_err();

    assert_eq!(diagnostics.0.len(), 1);
    assert_eq!(diagnostics.0[0].message, "unhandled");
  }

  #[test]
  fn awaited_resolutions_return_their_value() {
    let env = promise_env();
    let result = env
      .with(|ctx| {
        let promise = ctx.eval::<Value, _>("Promise.resolve(42)")?;
        Ok(await_promise(ctx, promise)?.as_int().unwrap())
      })
      .unwrap();

    assert_eq!(result, 42);
  }

  #[test]
  fn reading_byte_arrays_leaves_no_pending_exception() {
    let env = create_runtime(
      Arc::new(parcel_core::MemoryFileSystem::new()),
      &HashMap::new(),
      PathId::root(),
      Environment::Node,
    )
    .unwrap();
    env
      .with(|ctx| {
        for script in [
          "new TextDecoder().decode(new Uint8Array([104, 105]))",
          "require('crypto').createHash('sha256').update(new Uint8Array([1])).digest('hex')",
          "require('zlib').gzipSync(new DataView(new ArrayBuffer(1)))",
        ] {
          // Errors thrown to JS are caught here. A pending exception isn't.
          ctx.eval::<(), _>(format!("try {{ {script} }} catch {{}}"))?;
          assert!(!ctx.has_exception(), "{script} left an exception pending");
        }
        Ok(())
      })
      .unwrap();
  }

  fn promise_env() -> JsEnv {
    create_runtime(
      Arc::new(parcel_core::MemoryFileSystem::new()),
      &HashMap::new(),
      PathId::root(),
      Environment::Browser,
    )
    .unwrap()
  }

  fn assert_location(diagnostic: &Diagnostic, file: &str, line: u32, column: u32) {
    assert_eq!(diagnostic.code_frames.len(), 1);
    let frame = &diagnostic.code_frames[0];
    assert_eq!(
      frame.url,
      Some(SourceUrl::from_path(&PathId::new(
        &crate::test_utils::path(file)
      )))
    );
    assert_eq!(frame.code_highlights.len(), 1);
    let highlight = &frame.code_highlights[0];
    assert_eq!(highlight.start, Location { line, column });
    assert_eq!(highlight.end, Location { line, column });
  }
}

#[cfg(test)]
#[path = "../../core/tests/support/mod.rs"]
mod test_utils;
