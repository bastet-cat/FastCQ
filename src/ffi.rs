//! Narrow C ABI used by the Go cgo binding.

use crate::{AstNode, FastCq, FastCqConfig, IndexOptions};
use serde_json::{Value, json};
use std::{
    any::Any,
    collections::HashMap,
    ffi::{CStr, CString, c_char},
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};
use tokio::{
    runtime::{Builder, Runtime},
    task::JoinHandle,
};

/// Opaque pointer owned by a C ABI caller.
pub struct FastCqFfiHandle {
    runtime: Runtime,
    client: Arc<FastCq>,
    watchers: Mutex<HashMap<u64, JoinHandle<Result<(), crate::FastCqError>>>>,
    next_watcher_id: AtomicU64,
}

fn c_string(value: impl AsRef<str>) -> *mut c_char {
    let value = value.as_ref().replace('\0', "\\0");
    CString::new(value)
        .expect("NUL bytes were removed")
        .into_raw()
}

fn panic_message(payload: Box<dyn Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<String>() {
        return message.clone();
    }
    if let Some(message) = payload.downcast_ref::<&str>() {
        return (*message).to_owned();
    }
    "Rust panic in FastCQ C ABI".to_owned()
}

unsafe fn read_utf8(value: *const c_char, label: &str) -> Result<String, String> {
    if value.is_null() {
        return Err(format!("{label} must not be null"));
    }
    let value = unsafe { CStr::from_ptr(value) };
    value
        .to_str()
        .map(str::to_owned)
        .map_err(|_| format!("{label} must be valid UTF-8"))
}

fn response(result: Result<Value, String>) -> *mut c_char {
    let value = match result {
        Ok(result) => json!({ "ok": true, "result": result }),
        Err(error) => json!({ "ok": false, "error": error }),
    };
    c_string(value.to_string())
}

unsafe fn call_handle(
    handle: *mut FastCqFfiHandle,
    operation: impl FnOnce(&FastCqFfiHandle) -> Result<Value, String>,
) -> *mut c_char {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if handle.is_null() {
            return Err("FastCQ handle must not be null".to_owned());
        }
        operation(unsafe { &*handle })
    }))
    .unwrap_or_else(|panic| Err(panic_message(panic)));
    response(result)
}

/// Opens a FastCQ instance. The returned handle must be closed exactly once.
///
/// # Safety
/// Both input pointers must be valid, NUL-terminated UTF-8 strings. `error_out`
/// must point to writable storage for one C string pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fastcq_open(
    database_path: *const c_char,
    index_storage_root: *const c_char,
    error_out: *mut *mut c_char,
) -> *mut FastCqFfiHandle {
    if error_out.is_null() {
        return ptr::null_mut();
    }
    unsafe { *error_out = ptr::null_mut() };
    let opened = catch_unwind(AssertUnwindSafe(|| {
        let database_path = unsafe { read_utf8(database_path, "database_path")? };
        let index_storage_root = unsafe { read_utf8(index_storage_root, "index_storage_root")? };
        let runtime = Builder::new_multi_thread()
            .enable_time()
            .build()
            .map_err(|error| format!("creating Tokio runtime: {error}"))?;
        let config = FastCqConfig::new(database_path).with_index_storage_root(index_storage_root);
        let client = runtime
            .block_on(FastCq::open(config))
            .map_err(|error| error.to_string())?;
        Ok::<_, String>(Box::new(FastCqFfiHandle {
            runtime,
            client: Arc::new(client),
            watchers: Mutex::new(HashMap::new()),
            next_watcher_id: AtomicU64::new(1),
        }))
    }))
    .unwrap_or_else(|panic| Err(panic_message(panic)));

    match opened {
        Ok(handle) => Box::into_raw(handle),
        Err(error) => {
            unsafe { *error_out = c_string(error) };
            ptr::null_mut()
        }
    }
}

/// Releases a string returned by this ABI.
///
/// # Safety
/// `value` must be null or a pointer returned by this ABI and not previously freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fastcq_string_free(value: *mut c_char) {
    if !value.is_null() {
        drop(unsafe { CString::from_raw(value) });
    }
}

/// Stops and joins all active watchers, then closes the database handle.
///
/// # Safety
/// `handle` must be null or a live handle returned by `fastcq_open`; it must not
/// be used concurrently or closed more than once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fastcq_close(handle: *mut FastCqFfiHandle) {
    if handle.is_null() {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let handle = unsafe { Box::from_raw(handle) };
        let watchers = handle
            .watchers
            .lock()
            .map(|mut watchers| {
                watchers
                    .drain()
                    .map(|(_, watcher)| watcher)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        for watcher in &watchers {
            watcher.abort();
        }
        handle.runtime.block_on(async {
            for watcher in watchers {
                let _ = watcher.await;
            }
        });
    }));
}

/// Indexes and publishes one working tree. Returns a JSON response envelope.
///
/// # Safety
/// `handle` must be live; the string pointers must be valid NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fastcq_index_worktree(
    handle: *mut FastCqFfiHandle,
    repository_root: *const c_char,
    revision: *const c_char,
) -> *mut c_char {
    unsafe {
        call_handle(handle, |handle| {
            let repository_root = read_utf8(repository_root, "repository_root")?;
            let revision = read_utf8(revision, "revision")?;
            let result = handle
                .runtime
                .block_on(
                    handle
                        .client
                        .index_worktree(Path::new(&repository_root), revision),
                )
                .map_err(|error| error.to_string())?;
            Ok(json!({
                "generation": result.generation,
                "revision": result.revision,
                "files_read": result.files_read,
                "files_parsed": result.files_parsed,
                "files_reused": result.files_reused,
                "bytes_read": result.bytes_read,
                "elapsed_micros": result.elapsed_micros,
            }))
        })
    }
}

/// Indexes history reachable from the repository's local Git refs.
///
/// # Safety
/// `handle` must be live; `repository_root` must be a valid NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fastcq_index_git_history(
    handle: *mut FastCqFfiHandle,
    repository_root: *const c_char,
) -> *mut c_char {
    unsafe {
        call_handle(handle, |handle| {
            let repository_root = read_utf8(repository_root, "repository_root")?;
            let result = handle
                .runtime
                .block_on(
                    handle
                        .client
                        .index_git_history(Path::new(&repository_root), IndexOptions::default()),
                )
                .map_err(|error| error.to_string())?;
            Ok(json!({
                "reachable_commits": result.reachable_commits,
                "file_states": result.file_states,
                "parsed_blobs": result.parsed_blobs,
                "reused_blob_states": result.reused_blob_states,
                "excluded_files": result.excluded_files,
                "source_bytes": result.source_bytes,
                "symbol_projections": result.symbol_projections,
                "elapsed_micros": result.elapsed_micros,
            }))
        })
    }
}

/// Starts a watcher and returns its numeric ID in a JSON response envelope.
///
/// # Safety
/// `handle` must be live; `repository_root` must be a valid NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fastcq_watch_start(
    handle: *mut FastCqFfiHandle,
    repository_root: *const c_char,
) -> *mut c_char {
    unsafe {
        call_handle(handle, |handle| {
            let repository_root = read_utf8(repository_root, "repository_root")?;
            let id = handle.next_watcher_id.fetch_add(1, Ordering::Relaxed);
            let task = {
                let _runtime = handle.runtime.enter();
                handle
                    .client
                    .watch_worktree(repository_root, IndexOptions::default())
            };
            let mut watchers = handle
                .watchers
                .lock()
                .map_err(|_| "watcher registry is poisoned".to_owned())?;
            watchers.insert(id, task);
            Ok(json!({ "watcher_id": id }))
        })
    }
}

/// Stops a watcher. Repeated stop calls are reported as errors.
///
/// # Safety
/// `handle` must be live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fastcq_watch_stop(
    handle: *mut FastCqFfiHandle,
    watcher_id: u64,
) -> *mut c_char {
    unsafe {
        call_handle(handle, |handle| {
            let task = handle
                .watchers
                .lock()
                .map_err(|_| "watcher registry is poisoned".to_owned())?
                .remove(&watcher_id)
                .ok_or_else(|| format!("watcher {watcher_id} is not active"))?;
            task.abort();
            handle.runtime.block_on(async {
                let _ = task.await;
            });
            Ok(json!({ "stopped": true, "watcher_id": watcher_id }))
        })
    }
}

/// Searches exact syntactic identifiers in the current snapshot.
///
/// # Safety
/// `handle` must be live; `name` must be a valid NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fastcq_find_symbol(
    handle: *mut FastCqFfiHandle,
    name: *const c_char,
    limit: u64,
) -> *mut c_char {
    unsafe {
        call_handle(handle, |handle| {
            let name = read_utf8(name, "name")?;
            let result = handle
                .runtime
                .block_on(
                    handle
                        .client
                        .find_symbol(&name, limit.min(usize::MAX as u64) as usize),
                )
                .map_err(|error| error.to_string())?;
            Ok(match result {
                Some(result) => json!({
                    "query": result.query,
                    "generation": result.generation,
                    "revision": result.revision,
                    "matches": result.matches.into_iter().map(|item| json!({
                        "generation": item.generation,
                        "revision": item.revision,
                        "path": item.path,
                        "node_ordinal": item.node_ordinal,
                        "node_type": item.node_type,
                        "resolution": item.resolution,
                    })).collect::<Vec<_>>(),
                    "truncated": result.truncated,
                    "resolution": result.resolution,
                }),
                None => Value::Null,
            })
        })
    }
}

/// Reads a bounded AST from the current snapshot.
///
/// # Safety
/// `handle` must be live; `path` must be a valid NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fastcq_get_current_ast(
    handle: *mut FastCqFfiHandle,
    path: *const c_char,
    max_nodes: u64,
) -> *mut c_char {
    unsafe {
        call_handle(handle, |handle| {
            let path = read_utf8(path, "path")?;
            let result =
                handle
                    .runtime
                    .block_on(handle.client.get_current_ast(
                        Path::new(&path),
                        max_nodes.min(usize::MAX as u64) as usize,
                    ))
                    .map_err(|error| error.to_string())?;
            Ok(result.map_or(Value::Null, |result| {
                json!({
                    "generation": result.generation,
                    "structural_hash": result.structural_hash,
                    "source_bytes": result.source_bytes,
                    "node_count": result.node_count,
                    "ast": ast_node_json(&result.ast),
                    "truncated": result.truncated,
                })
            }))
        })
    }
}

fn ast_node_json(node: &AstNode) -> Value {
    json!({
        "node_type": node.node_type,
        "field": node.field,
        "value": node.value,
        "children": node.children.iter().map(ast_node_json).collect::<Vec<_>>(),
    })
}
