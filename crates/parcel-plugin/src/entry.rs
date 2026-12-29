//! The bodies of the entry points [`register_plugin!`](crate::register_plugin)
//! exports, generic over the plugin type.
//!
//! The macro expands in the plugin's crate, so everything it calls has to be
//! public. Keeping the bodies here, rather than in the macro, keeps that to these
//! `#[doc(hidden)]` functions. They take Parcel's structs as untyped pointers, so
//! the raw types, whose buffers free themselves through Parcel, never become
//! reachable, let alone constructible, from safe code outside the SDK.

// The closures return what the plugin's methods do, whose error type is the
// public `Diagnostic`, so its size is not this module's to choose.
#![allow(clippy::result_large_err)]

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::{
  Asset, BuiltEntry, Bundle, BundleGraph, Config, ContentBuffer, Dependency, Diagnostic,
  GenerateDependency, GeneratedModule, LinkDependency, Options, Plugin, ReportEvent, api, ffi,
  panic_message,
};

/// Runs `call`, turning a panic into a diagnostic naming `scope`, and writes
/// any failure to `diagnostic`. Returns the result on success.
pub(crate) fn guard<R>(
  scope: &str,
  diagnostic: *mut ffi::DiagnosticOptions,
  call: impl FnOnce() -> Result<R, Diagnostic>,
) -> Option<R> {
  let error = match catch_unwind(AssertUnwindSafe(call)) {
    Ok(Ok(value)) => return Some(value),
    Ok(Err(error)) => error,
    Err(payload) => Diagnostic::new(format!(
      "plugin panicked in {scope}: {}",
      panic_message(payload)
    )),
  };
  // A NULL out-param is written nothing; otherwise it is the one Parcel passed,
  // whose list to build a diagnostic in is already there.
  unsafe { error.write_to_raw(diagnostic, (*diagnostic).diagnostics) };
  None
}

/// # Safety
///
/// Called only as `parcel_plugin_init2`, with the arguments Parcel passed.
pub unsafe fn init<T: Plugin>(
  args: *const c_void,
  out_state: *mut *mut c_void,
  diagnostic: *mut c_void,
) -> u8 {
  unsafe { init_typed::<T>(args.cast(), out_state, diagnostic.cast()) }.0
}

unsafe fn init_typed<T: Plugin>(
  args: *const ffi::InitArgs,
  out_state: *mut *mut c_void,
  diagnostic: *mut ffi::DiagnosticOptions,
) -> ffi::InitStatus {
  if args.is_null() {
    return ffi::InitStatus::Incompatible;
  }
  // Copied up to the `size` Parcel reports, since a Parcel built before a field
  // this SDK knows was appended allocates less. Every field read here is in the
  // first layout, which any Parcel calling `parcel_plugin_init2` fills in.
  let min_size = std::mem::offset_of!(ffi::InitArgs, options) + size_of::<ffi::Options>();
  let Some(args) = (unsafe { crate::read_sized(args, min_size) }) else {
    return ffi::InitStatus::Incompatible;
  };

  // Must come first: every other SDK call, including writing a diagnostic, goes
  // through this table. Returning Incompatible rather than a message is what
  // keeps that from being circular — Parcel writes the message.
  if !unsafe { api::init_api(args.api) } {
    return ffi::InitStatus::Incompatible;
  }

  let bytes = unsafe { slice(args.config, args.config_len) };
  let path = std::str::from_utf8(unsafe { slice(args.config_path, args.config_path_len) })
    .unwrap_or_default();
  let config = Config::new(bytes, std::path::Path::new(path));
  let options = unsafe { Options::from_raw(args.options) };
  match guard("init", diagnostic, || T::new(&config, &options)) {
    Some(plugin) => {
      if !out_state.is_null() {
        unsafe { *out_state = Box::into_raw(Box::new(plugin)) as *mut c_void };
      }
      ffi::InitStatus::Ok
    }
    None => ffi::InitStatus::Error,
  }
}

/// The `len` bytes at `ptr`, which may be NULL when `len` is 0.
unsafe fn slice<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
  if ptr.is_null() || len == 0 {
    &[]
  } else {
    unsafe { std::slice::from_raw_parts(ptr, len) }
  }
}

/// # Safety
///
/// Called only as `parcel_plugin_deinit`, with a state `init::<T>` created.
pub unsafe fn deinit<T: Plugin>(state: *mut c_void) {
  if state.is_null() {
    return;
  }
  // A panic in the plugin's `Drop` must not unwind into Parcel. There is no
  // diagnostic to report it through, so it goes no further than the panic hook.
  let _ = catch_unwind(AssertUnwindSafe(|| {
    drop(unsafe { Box::from_raw(state as *mut T) })
  }));
}

/// # Safety
///
/// Called only as `parcel_plugin_transform`, with the arguments Parcel passed.
pub unsafe fn transform<T: Plugin>(
  raw_asset: u64,
  raw_options: u64,
  state: *mut c_void,
  diagnostic: *mut c_void,
) {
  let diagnostic: *mut ffi::DiagnosticOptions = diagnostic.cast();
  let mut asset = unsafe { Asset::from_raw(raw_asset, raw_options) };
  let options = unsafe { Options::from_raw(raw_options) };
  let plugin = unsafe { &*(state as *const T) };
  guard("transform", diagnostic, || {
    plugin.transform(&mut asset, &options)
  });
}

/// # Safety
///
/// Called only as `parcel_plugin_resolve`, with the arguments Parcel passed.
#[allow(clippy::too_many_arguments)]
pub unsafe fn resolve<T: Plugin>(
  raw_dependency: u64,
  specifier: *const u8,
  specifier_len: usize,
  pipeline: *const u8,
  pipeline_len: usize,
  raw_options: u64,
  result: *mut c_void,
  state: *mut c_void,
  diagnostic: *mut c_void,
) {
  let diagnostic: *mut ffi::DiagnosticOptions = diagnostic.cast();
  let result: *mut ffi::ResolveResult = result.cast();
  let specifier = unsafe {
    std::str::from_utf8(std::slice::from_raw_parts(specifier, specifier_len)).unwrap_or("")
  };
  let pipeline = if pipeline.is_null() || pipeline_len == 0 {
    None
  } else {
    unsafe { std::str::from_utf8(std::slice::from_raw_parts(pipeline, pipeline_len)) }.ok()
  };
  let dependency = unsafe { Dependency::from_raw(raw_dependency, raw_options) };
  let options = unsafe { Options::from_raw(raw_options) };
  let plugin = unsafe { &*(state as *const T) };
  guard("resolve", diagnostic, || {
    let resolution = plugin.resolve(&dependency, specifier, pipeline, &options)?;
    if !result.is_null() {
      unsafe { resolution.write_to_raw(result) }?;
    }
    Ok(())
  });
}

/// # Safety
///
/// Called only as `parcel_plugin_load`, with the arguments Parcel passed.
pub unsafe fn load<T: Plugin>(args: *const c_void, state: *mut c_void, diagnostic: *mut c_void) {
  let diagnostic: *mut ffi::DiagnosticOptions = diagnostic.cast();
  let plugin = unsafe { &*(state as *const T) };
  guard("load", diagnostic, || {
    let min_size = std::mem::offset_of!(ffi::LoadArgs, options) + size_of::<ffi::Options>();
    let Some(args) = (unsafe { crate::read_sized(args.cast::<ffi::LoadArgs>(), min_size) }) else {
      return Err(Diagnostic::new("Parcel passed invalid arguments to load"));
    };
    let mut asset = unsafe { Asset::from_raw(args.asset, args.options) };
    let options = unsafe { Options::from_raw(args.options) };
    plugin.load(&mut asset, &options)
  });
}

/// # Safety
///
/// Called only as `parcel_plugin_resolve_entry`, with the arguments Parcel passed.
pub unsafe fn resolve_entry<T: Plugin>(
  path: *const u8,
  path_len: usize,
  options: ffi::Options,
  entries_out: ffi::Entries,
  state: *mut c_void,
  diagnostic: *mut c_void,
) -> bool {
  let diagnostic: *mut ffi::DiagnosticOptions = diagnostic.cast();
  let plugin = unsafe { &*(state as *const T) };
  guard("resolve_entry", diagnostic, || {
    let path = unsafe { std::slice::from_raw_parts(path, path_len) };
    let path = std::str::from_utf8(path)
      .map_err(|_| Diagnostic::new("Parcel passed an entry path that is not valid UTF-8"))?;
    let options = unsafe { Options::from_raw(options) };
    let Some(entries) = plugin.resolve_entry(std::path::Path::new(path), &options)? else {
      return Ok(false);
    };
    for entry in &entries {
      entry.add(entries_out)?;
    }
    Ok(true)
  })
  .unwrap_or(false)
}

/// # Safety
///
/// Called only as `parcel_plugin_generate_outputs`, with the arguments Parcel passed.
pub unsafe fn generate_outputs<T: Plugin>(
  entries: *const c_void,
  entries_len: usize,
  raw_bundle_graph: u64,
  raw_options: u64,
  outputs: ffi::Outputs,
  state: *mut c_void,
  diagnostic: *mut c_void,
) {
  let diagnostic: *mut ffi::DiagnosticOptions = diagnostic.cast();
  let bundle_graph = unsafe { BundleGraph::from_raw(raw_bundle_graph, raw_options) };
  let options = unsafe { Options::from_raw(raw_options) };
  let plugin = unsafe { &*(state as *const T) };
  guard("generate_outputs", diagnostic, || {
    let entries =
      unsafe { std::slice::from_raw_parts(entries.cast::<ffi::BuiltEntry>(), entries_len) }
        .iter()
        .map(|entry| unsafe { BuiltEntry::from_raw(entry) })
        .collect::<Result<Vec<_>, _>>()?;
    for output in plugin.generate_outputs(&entries, &bundle_graph, &options)? {
      output.add(outputs)?;
    }
    Ok(())
  });
}

/// # Safety
///
/// Called only as `parcel_plugin_name`, with the arguments Parcel passed.
pub unsafe fn name<T: Plugin>(
  raw_bundle_graph: u64,
  raw_bundle: u64,
  raw_options: u64,
  name: *mut c_void,
  state: *mut c_void,
  diagnostic: *mut c_void,
) {
  let diagnostic: *mut ffi::DiagnosticOptions = diagnostic.cast();
  let name: *mut ffi::Buffer = name.cast();
  let bundle_graph = unsafe { BundleGraph::from_raw(raw_bundle_graph, raw_options) };
  let bundle = unsafe { Bundle::from_raw(raw_bundle, raw_options) };
  let options = unsafe { Options::from_raw(raw_options) };
  let plugin = unsafe { &*(state as *const T) };
  if let Some(Some(chosen)) = guard("name", diagnostic, || {
    plugin.name(&bundle_graph, &bundle, &options)
  }) && !name.is_null()
  {
    unsafe { api::buffer_write_utf8(name, chosen.as_ptr(), chosen.len()) };
  }
}

/// # Safety
///
/// Called only as `parcel_plugin_optimize`, with the arguments Parcel passed.
#[allow(clippy::too_many_arguments)]
pub unsafe fn optimize<T: Plugin>(
  raw_bundle_graph: u64,
  raw_bundle: u64,
  contents: *const u8,
  contents_len: usize,
  source_map: *const u8,
  source_map_len: usize,
  raw_options: u64,
  result: *mut c_void,
  state: *mut c_void,
  diagnostic: *mut c_void,
) {
  let diagnostic: *mut ffi::DiagnosticOptions = diagnostic.cast();
  let result: *mut ffi::OptimizeResult = result.cast();
  let bundle_graph = unsafe { BundleGraph::from_raw(raw_bundle_graph, raw_options) };
  let bundle = unsafe { Bundle::from_raw(raw_bundle, raw_options) };
  let contents = if contents.is_null() || contents_len == 0 {
    &[]
  } else {
    unsafe { std::slice::from_raw_parts(contents, contents_len) }
  };
  let source_map = if source_map.is_null() {
    None
  } else if source_map_len == 0 {
    Some(&[][..])
  } else {
    Some(unsafe { std::slice::from_raw_parts(source_map, source_map_len) })
  };
  let options = unsafe { Options::from_raw(raw_options) };
  let plugin = unsafe { &*(state as *const T) };
  let Some(optimized) = guard("optimize", diagnostic, || {
    plugin.optimize(&bundle_graph, &bundle, contents, source_map, &options)
  }) else {
    return;
  };
  if result.is_null() {
    return;
  }
  unsafe {
    match optimized.contents {
      ContentBuffer::Bytes(contents) => {
        api::buffer_write(&mut (*result).contents, contents.as_ptr(), contents.len())
      }
      ContentBuffer::String(contents) => {
        api::buffer_write_utf8(&mut (*result).contents, contents.as_ptr(), contents.len())
      }
    }
    if let Some(source_map) = optimized.source_map {
      api::buffer_write(
        &mut (*result).source_map,
        source_map.as_ptr(),
        source_map.len(),
      );
    }
  }
}

/// # Safety
///
/// Called only as `parcel_plugin_report`, with the arguments Parcel passed.
pub unsafe fn report<T: Plugin>(
  event: *const c_void,
  raw_options: u64,
  state: *mut c_void,
  diagnostic: *mut c_void,
) {
  let diagnostic: *mut ffi::DiagnosticOptions = diagnostic.cast();
  // An event kind this SDK predates. Reporting nothing is the only correct
  // thing to do with it.
  let Some(event) = (unsafe { ReportEvent::from_raw(event.cast(), raw_options) }) else {
    return;
  };
  let options = unsafe { Options::from_raw(raw_options) };
  let plugin = unsafe { &*(state as *const T) };
  match &event {
    ReportEvent::BuildStart => guard("build_start", diagnostic, || plugin.build_start(&options)),
    ReportEvent::BuildSuccess(event) => guard("build_success", diagnostic, || {
      plugin.build_success(event, &options)
    }),
    ReportEvent::BuildFailure(event) => guard("build_failure", diagnostic, || {
      plugin.build_failure(event, &options)
    }),
    ReportEvent::Log(event) => guard("log", diagnostic, || plugin.log(event, &options)),
  };
}

/// Writes the module a plugin generated into the `GeneratedModule` Parcel passed.
unsafe fn write_module(result: *mut ffi::GeneratedModule, module: GeneratedModule) {
  if result.is_null() {
    return;
  }
  let code = module.code.into_encoded();
  let exports = crate::link::encode_exports(module.exports);
  unsafe {
    api::buffer_write(&mut (*result).code, code.as_ptr(), code.len());
    api::buffer_write(&mut (*result).exports, exports.as_ptr(), exports.len());
    if let Some(id) = module.id {
      api::buffer_write_utf8(&mut (*result).id, id.as_ptr(), id.len());
    }
    (*result).generated = true;
  }
}

/// # Safety
///
/// Called only as `parcel_plugin_link`, with the arguments Parcel passed.
pub unsafe fn link<T: Plugin>(
  raw_bundle_graph: u64,
  dependency: *const c_void,
  raw_options: u64,
  result: *mut c_void,
  state: *mut c_void,
  diagnostic: *mut c_void,
) {
  let diagnostic: *mut ffi::DiagnosticOptions = diagnostic.cast();
  let min_size = std::mem::offset_of!(ffi::LinkDependency, bundle) + size_of::<usize>();
  if dependency.is_null() {
    return;
  }
  let Some(raw) =
    (unsafe { crate::read_sized(dependency.cast::<ffi::LinkDependency>(), min_size) })
  else {
    return;
  };
  let dependency = LinkDependency::from_raw(&raw);
  let bundle_graph = unsafe { BundleGraph::from_raw(raw_bundle_graph, raw_options) };
  let options = unsafe { Options::from_raw(raw_options) };
  let plugin = unsafe { &*(state as *const T) };
  if let Some(Some(module)) = guard("link", diagnostic, || {
    plugin.link(&dependency, &bundle_graph, &options)
  }) {
    unsafe { write_module(result.cast(), module) };
  }
}

/// # Safety
///
/// Called only as `parcel_plugin_generate`, with the arguments Parcel passed.
pub unsafe fn generate<T: Plugin>(
  raw_bundle_graph: u64,
  dependency: *const c_void,
  raw_options: u64,
  result: *mut c_void,
  state: *mut c_void,
  diagnostic: *mut c_void,
) {
  let diagnostic: *mut ffi::DiagnosticOptions = diagnostic.cast();
  let min_size =
    std::mem::offset_of!(ffi::GenerateDependency, dependency_index) + size_of::<usize>();
  if dependency.is_null() {
    return;
  }
  let Some(raw) =
    (unsafe { crate::read_sized(dependency.cast::<ffi::GenerateDependency>(), min_size) })
  else {
    return;
  };
  let dependency = GenerateDependency::from_raw(&raw);
  let bundle_graph = unsafe { BundleGraph::from_raw(raw_bundle_graph, raw_options) };
  let options = unsafe { Options::from_raw(raw_options) };
  let plugin = unsafe { &*(state as *const T) };
  if let Some(Some(module)) = guard("generate", diagnostic, || {
    plugin.generate(&dependency, &bundle_graph, &options)
  }) {
    unsafe { write_module(result.cast(), module) };
  }
}

/// # Safety
///
/// Called only as `parcel_plugin_link_entry`, with the arguments Parcel passed.
pub unsafe fn link_entry<T: Plugin>(
  raw_bundle_graph: u64,
  bundle: usize,
  raw_options: u64,
  result: *mut c_void,
  state: *mut c_void,
  diagnostic: *mut c_void,
) {
  let diagnostic: *mut ffi::DiagnosticOptions = diagnostic.cast();
  let bundle_graph = unsafe { BundleGraph::from_raw(raw_bundle_graph, raw_options) };
  let options = unsafe { Options::from_raw(raw_options) };
  let plugin = unsafe { &*(state as *const T) };
  if let Some(Some(module)) = guard("link_entry", diagnostic, || {
    plugin.link_entry(bundle, &bundle_graph, &options)
  }) {
    unsafe { write_module(result.cast(), module) };
  }
}
