//! FFI bridge for loading and invoking native shared library (.so/.dylib) functions.
//!
//! Provides:
//! - `parse_lib_entrypoint()` — splits `path:symbol` into path + optional symbol
//! - `load_library()` — loads and caches shared libraries via `libloading`
//! - `invoke_lib_scalar()` — calls a C scalar function through Arrow FFI
//! - `LibAccumulator` — wraps C aggregate function state for DataFusion
//! - `load_lib_manifest()` — bulk function discovery from shared libraries

use crate::bridge::manifest::Manifest;
use arrow::array::ArrayRef;
use arrow::datatypes::DataType;
use arrow::ffi::{FFI_ArrowArray, FFI_ArrowSchema};
use bundlebase_common::BundlebaseError;
use datafusion::scalar::ScalarValue;
use libloading::{Library, Symbol};
use std::collections::HashMap;
use std::ffi::CStr;
use std::sync::{Arc, Mutex};

/// Parse a lib/IPC entrypoint string in `"path:symbol"` format.
///
/// The colon convention mirrors Python's `module:function` pattern.
/// If no colon is present, returns `None` for the symbol (caller uses default).
///
/// # Examples
/// - `"./mylib.so:double_val"` → `("./mylib.so", Some("double_val"))`
/// - `"./mylib.so"` → `("./mylib.so", None)`
pub fn parse_lib_entrypoint(entrypoint: &str) -> Result<(&str, Option<&str>), BundlebaseError> {
    if entrypoint.is_empty() {
        return Err("Lib function entrypoint string cannot be empty".into());
    }

    // Use rsplit to find the last colon, since paths may contain colons (e.g., Windows)
    if let Some(colon_pos) = entrypoint.rfind(':') {
        let path = &entrypoint[..colon_pos];
        let symbol = &entrypoint[colon_pos + 1..];

        if path.is_empty() {
            return Err(format!(
                "Invalid lib function entrypoint '{}'. Path before ':' cannot be empty.",
                entrypoint
            )
            .into());
        }
        if symbol.is_empty() {
            return Err(format!(
                "Invalid lib function entrypoint '{}'. Symbol after ':' cannot be empty.",
                entrypoint
            )
            .into());
        }

        Ok((path, Some(symbol)))
    } else {
        Ok((entrypoint, None))
    }
}

/// Global cache of loaded shared libraries.
///
/// Libraries are kept open for the process lifetime to avoid reloading.
static LIB_CACHE: std::sync::LazyLock<Mutex<HashMap<String, Arc<Library>>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// Clear the global shared library cache.
///
/// Useful for testing or when libraries need to be reloaded.
pub fn clear_lib_cache() {
    if let Ok(mut cache) = LIB_CACHE.lock() {
        cache.clear();
    }
}

/// Load a shared library, using a cache to avoid reloading.
///
/// # Safety
/// Loading a shared library executes its init functions and trusts the library code.
pub fn load_library(path: &str) -> Result<Arc<Library>, BundlebaseError> {
    let mut cache = LIB_CACHE.lock().map_err(|e| {
        BundlebaseError::from(format!("Failed to acquire library cache lock: {}", e))
    })?;

    if let Some(lib) = cache.get(path) {
        return Ok(Arc::clone(lib));
    }

    let lib = unsafe { Library::new(path) }.map_err(|e| {
        BundlebaseError::from(format!("Failed to load shared library '{}': {}", path, e))
    })?;

    let lib = Arc::new(lib);
    cache.insert(path.to_string(), Arc::clone(&lib));
    Ok(lib)
}

/// C function signature for scalar UDFs.
///
/// Returns 0 on success, non-zero on error.
type ScalarFn = unsafe extern "C" fn(
    args: *const *const FFI_ArrowArray,
    arg_schemas: *const *const FFI_ArrowSchema,
    n_args: i64,
    out_array: *mut FFI_ArrowArray,
    out_schema: *mut FFI_ArrowSchema,
    err_buf: *mut u8,
    err_buf_len: i64,
) -> i32;

/// Invoke a scalar function from a shared library.
///
/// Converts Arrow arrays to FFI, calls the C function, converts back.
pub fn invoke_lib_scalar(
    lib_path: &str,
    symbol: &str,
    args: &[ArrayRef],
    expected_rows: usize,
) -> Result<ArrayRef, BundlebaseError> {
    let lib = load_library(lib_path)?;

    let func: Symbol<ScalarFn> = unsafe { lib.get(symbol.as_bytes()) }.map_err(|e| {
        BundlebaseError::from(format!(
            "Symbol '{}' not found in '{}': {}",
            symbol, lib_path, e
        ))
    })?;

    // Convert each ArrayRef to FFI structs
    let mut ffi_arrays: Vec<FFI_ArrowArray> = Vec::with_capacity(args.len());
    let mut ffi_schemas: Vec<FFI_ArrowSchema> = Vec::with_capacity(args.len());

    for arg in args {
        let data = arg.to_data();
        let (ffi_array, ffi_schema) = arrow::ffi::to_ffi(&data)
            .map_err(|e| BundlebaseError::from(format!("Failed to convert arg to FFI: {}", e)))?;
        ffi_arrays.push(ffi_array);
        ffi_schemas.push(ffi_schema);
    }

    // Build pointer arrays
    let arg_ptrs: Vec<*const FFI_ArrowArray> = ffi_arrays.iter().map(|a| a as *const _).collect();
    let schema_ptrs: Vec<*const FFI_ArrowSchema> =
        ffi_schemas.iter().map(|s| s as *const _).collect();

    // Prepare output
    let mut out_array = FFI_ArrowArray::empty();
    let mut out_schema = FFI_ArrowSchema::empty();

    // Error buffer
    let mut err_buf = vec![0u8; 1024];

    let rc = unsafe {
        func(
            arg_ptrs.as_ptr(),
            schema_ptrs.as_ptr(),
            args.len() as i64,
            &mut out_array,
            &mut out_schema,
            err_buf.as_mut_ptr(),
            err_buf.len() as i64,
        )
    };

    // The C function consumed the input FFI arrays via ptr::read + from_ffi.
    // We must forget them to prevent double-free (release callback already called).
    for ffi_array in ffi_arrays {
        std::mem::forget(ffi_array);
    }

    if rc != 0 {
        let err_msg = extract_c_error(&err_buf);
        return Err(format!(
            "Lib scalar function '{}' in '{}' failed (rc={}): {}",
            symbol, lib_path, rc, err_msg
        )
        .into());
    }

    // Convert FFI output back to ArrayRef
    let out_data = unsafe { arrow::ffi::from_ffi(out_array, &out_schema) }
        .map_err(|e| BundlebaseError::from(format!("Failed to convert FFI output: {}", e)))?;

    let result = arrow::array::make_array(out_data);
    // A scalar UDF returns one value per input row; validate against the
    // batch row count (not args[0].len(), which is unavailable for zero-arg
    // functions — bb-nt8).
    validate_scalar_result_rows(result, expected_rows, symbol, lib_path)
}

/// A scalar UDF must return exactly one value per input row — a wrong length
/// would silently splice a truncated/misaligned column into the query
/// (bb-dvo.4; the IPC path validates identically in `assemble_scalar_result`).
fn validate_scalar_result_rows(
    result: ArrayRef,
    expected_rows: usize,
    symbol: &str,
    lib_path: &str,
) -> Result<ArrayRef, BundlebaseError> {
    if result.len() != expected_rows {
        return Err(format!(
            "Lib scalar function '{}' in '{}' returned {} rows for {} input rows",
            symbol,
            lib_path,
            result.len(),
            expected_rows
        )
        .into());
    }
    Ok(result)
}

/// Extract a null-terminated C string from a buffer.
fn extract_c_error(buf: &[u8]) -> String {
    match buf.iter().position(|&b| b == 0) {
        Some(nul_pos) => String::from_utf8_lossy(&buf[..nul_pos]).to_string(),
        None => String::from_utf8_lossy(buf).to_string(),
    }
}

// ==================== Aggregate function C ABI types ====================

type CreateStateFn = unsafe extern "C" fn() -> *mut std::ffi::c_void;

type AccumulateFn = unsafe extern "C" fn(
    state: *mut std::ffi::c_void,
    args: *const *const FFI_ArrowArray,
    arg_schemas: *const *const FFI_ArrowSchema,
    n_args: i64,
    err_buf: *mut u8,
    err_buf_len: i64,
) -> i32;

type EvaluateFn = unsafe extern "C" fn(
    state: *mut std::ffi::c_void,
    out_array: *mut FFI_ArrowArray,
    out_schema: *mut FFI_ArrowSchema,
    err_buf: *mut u8,
    err_buf_len: i64,
) -> i32;

type FreeStateFn = unsafe extern "C" fn(state: *mut std::ffi::c_void);

/// Accumulator backed by a native shared library aggregate function.
///
/// Wraps an opaque `void*` state pointer and delegates to the C ABI symbols.
pub struct LibAccumulator {
    lib: Arc<Library>,
    lib_path: String,
    symbol: String,
    state: *mut std::ffi::c_void,
    #[allow(dead_code)]
    return_type: DataType,
    /// Whether the library exports `<symbol>_merge` — resolved once at
    /// creation (accumulators are created per GROUP BY group; a dlsym on
    /// every merge_batch call was measurable overhead).
    has_merge: bool,
}

// Safety: The C library manages its own state; we only pass the pointer across threads.
// The void* state is only accessed through &mut self methods.
unsafe impl Send for LibAccumulator {}
unsafe impl Sync for LibAccumulator {}

impl std::fmt::Debug for LibAccumulator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LibAccumulator")
            .field("lib_path", &self.lib_path)
            .field("symbol", &self.symbol)
            .finish()
    }
}

impl LibAccumulator {
    /// Create a new accumulator by calling `<symbol>_create_state()`.
    pub fn new(
        lib_path: &str,
        symbol: &str,
        return_type: DataType,
    ) -> Result<Self, BundlebaseError> {
        let lib = load_library(lib_path)?;
        let create_sym = format!("{}_create_state", symbol);

        let create_fn: Symbol<CreateStateFn> =
            unsafe { lib.get(create_sym.as_bytes()) }.map_err(|e| {
                BundlebaseError::from(format!(
                    "Symbol '{}' not found in '{}': {}",
                    create_sym, lib_path, e
                ))
            })?;

        let state = unsafe { create_fn() };

        let merge_sym = format!("{}_merge", symbol);
        let has_merge = unsafe { lib.get::<AccumulateFn>(merge_sym.as_bytes()) }.is_ok();

        Ok(Self {
            lib,
            lib_path: lib_path.to_string(),
            symbol: symbol.to_string(),
            state,
            return_type,
            has_merge,
        })
    }

    fn get_symbol<T>(&self, suffix: &str) -> Result<Symbol<'_, T>, BundlebaseError> {
        let sym_name = format!("{}_{}", self.symbol, suffix);
        unsafe { self.lib.get(sym_name.as_bytes()) }.map_err(|e| {
            BundlebaseError::from(format!(
                "Symbol '{}' not found in '{}': {}",
                sym_name, self.lib_path, e
            ))
        })
    }
}

impl LibAccumulator {
    /// Invoke an accumulate-shaped C function (`<symbol>_<suffix>`) with the
    /// given arrays. Shared by `update_batch` (accumulate) and `merge_batch`
    /// (merge).
    fn call_state_fn(
        &mut self,
        suffix: &str,
        values: &[ArrayRef],
    ) -> datafusion::common::Result<()> {
        let accumulate_fn: Symbol<AccumulateFn> = self
            .get_symbol(suffix)
            .map_err(|e| datafusion::common::DataFusionError::Execution(e.to_string()))?;

        let mut ffi_arrays: Vec<FFI_ArrowArray> = Vec::with_capacity(values.len());
        let mut ffi_schemas: Vec<FFI_ArrowSchema> = Vec::with_capacity(values.len());

        for val in values {
            let data = val.to_data();
            let (ffi_array, ffi_schema) = arrow::ffi::to_ffi(&data).map_err(|e| {
                datafusion::common::DataFusionError::Execution(format!(
                    "Failed to convert arg to FFI: {}",
                    e
                ))
            })?;
            ffi_arrays.push(ffi_array);
            ffi_schemas.push(ffi_schema);
        }

        let arg_ptrs: Vec<*const FFI_ArrowArray> =
            ffi_arrays.iter().map(|a| a as *const _).collect();
        let schema_ptrs: Vec<*const FFI_ArrowSchema> =
            ffi_schemas.iter().map(|s| s as *const _).collect();

        let mut err_buf = vec![0u8; 1024];

        let rc = unsafe {
            accumulate_fn(
                self.state,
                arg_ptrs.as_ptr(),
                schema_ptrs.as_ptr(),
                values.len() as i64,
                err_buf.as_mut_ptr(),
                err_buf.len() as i64,
            )
        };

        // C function consumed the FFI arrays; prevent double-free
        for ffi_array in ffi_arrays {
            std::mem::forget(ffi_array);
        }

        if rc != 0 {
            let err_msg = extract_c_error(&err_buf);
            return Err(datafusion::common::DataFusionError::Execution(format!(
                "Lib {} for '{}' failed: {}",
                suffix, self.symbol, err_msg
            )));
        }

        Ok(())
    }
}

impl datafusion::logical_expr::Accumulator for LibAccumulator {
    fn update_batch(&mut self, values: &[ArrayRef]) -> datafusion::common::Result<()> {
        self.call_state_fn("accumulate", values)
    }

    fn merge_batch(&mut self, states: &[ArrayRef]) -> datafusion::common::Result<()> {
        if states.is_empty() {
            return Ok(());
        }
        // Prefer a dedicated `<symbol>_merge` export (same C ABI as
        // accumulate, receiving the partial-state arrays). Without one, fall
        // back to feeding partials through accumulate — correct ONLY for
        // aggregates where merging equals accumulating the partial results
        // (sum/min/max-style); warn so authors of other aggregates know their
        // multi-partition results are at risk (bb-dvo.8).
        if self.has_merge {
            return self.call_state_fn("merge", states);
        }
        // Warn once per (lib, symbol) process-wide — accumulators are created
        // per GROUP BY group, so a per-accumulator flag spams the log.
        {
            use std::collections::HashSet;
            use std::sync::Mutex;
            static WARNED: Mutex<Option<HashSet<String>>> = Mutex::new(None);
            let key = format!("{}::{}", self.lib_path, self.symbol);
            let mut warned = WARNED
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if warned.get_or_insert_with(HashSet::new).insert(key) {
                log::warn!(
                    "Lib aggregate '{}' in '{}' has no {}_merge export; merging partial \
                     states via {}_accumulate — correct only for sum/min/max-style \
                     aggregates",
                    self.symbol,
                    self.lib_path,
                    self.symbol,
                    self.symbol
                );
            }
        }
        self.call_state_fn("accumulate", states)
    }

    fn evaluate(&mut self) -> datafusion::common::Result<ScalarValue> {
        let evaluate_fn: Symbol<EvaluateFn> = self
            .get_symbol("evaluate")
            .map_err(|e| datafusion::common::DataFusionError::Execution(e.to_string()))?;

        let mut out_array = FFI_ArrowArray::empty();
        let mut out_schema = FFI_ArrowSchema::empty();
        let mut err_buf = vec![0u8; 1024];

        let rc = unsafe {
            evaluate_fn(
                self.state,
                &mut out_array,
                &mut out_schema,
                err_buf.as_mut_ptr(),
                err_buf.len() as i64,
            )
        };

        if rc != 0 {
            let err_msg = extract_c_error(&err_buf);
            return Err(datafusion::common::DataFusionError::Execution(format!(
                "Lib evaluate for '{}' failed: {}",
                self.symbol, err_msg
            )));
        }

        let out_data = unsafe { arrow::ffi::from_ffi(out_array, &out_schema) }.map_err(|e| {
            datafusion::common::DataFusionError::Execution(format!(
                "Failed to convert FFI output: {}",
                e
            ))
        })?;

        let array = arrow::array::make_array(out_data);
        if array.len() != 1 {
            return Err(datafusion::common::DataFusionError::Execution(format!(
                "Lib evaluate for '{}' returned {} elements, expected 1",
                self.symbol,
                array.len()
            )));
        }

        ScalarValue::try_from_array(&array, 0)
    }

    fn state(&mut self) -> datafusion::common::Result<Vec<ScalarValue>> {
        // For simple aggregates, the state IS the current running value
        Ok(vec![self.evaluate()?])
    }

    fn size(&self) -> usize {
        std::mem::size_of::<Self>() + self.lib_path.len() + self.symbol.len()
    }
}

impl Drop for LibAccumulator {
    fn drop(&mut self) {
        if !self.state.is_null() {
            let free_sym = format!("{}_free_state", self.symbol);
            if let Ok(free_fn) = unsafe { self.lib.get::<FreeStateFn>(free_sym.as_bytes()) } {
                unsafe { free_fn(self.state) };
            }
        }
    }
}

// ==================== Manifest discovery ====================

/// C function signature for the manifest function.
type ManifestFn = unsafe extern "C" fn() -> *const std::ffi::c_char;

/// C function to free the manifest string.
type FreeManifestFn = unsafe extern "C" fn(ptr: *const std::ffi::c_char);

/// Load a function manifest from a shared library.
///
/// Calls the `bundlebase_functions()` C symbol, parses the returned JSON.
pub fn load_lib_manifest(lib_path: &str) -> Result<Manifest, BundlebaseError> {
    let lib = load_library(lib_path)?;

    let manifest_fn: Symbol<ManifestFn> =
        unsafe { lib.get(b"bundlebase_functions") }.map_err(|e| {
            BundlebaseError::from(format!(
                "Symbol 'bundlebase_functions' not found in '{}': {}. \
                 Library must export this function for bulk discovery.",
                lib_path, e
            ))
        })?;

    let ptr = unsafe { manifest_fn() };
    if ptr.is_null() {
        return Err(format!("bundlebase_functions() in '{}' returned null", lib_path).into());
    }

    let json_str = unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .map_err(|e| {
            BundlebaseError::from(format!("Invalid UTF-8 from bundlebase_functions(): {}", e))
        })?
        .to_string();

    // Free the manifest string if the library provides a free function
    if let Ok(free_fn) = unsafe { lib.get::<FreeManifestFn>(b"bundlebase_free_manifest") } {
        unsafe { free_fn(ptr) };
    }

    let manifest: Manifest = serde_json::from_str(&json_str).map_err(|e| {
        BundlebaseError::from(format!(
            "Failed to parse manifest JSON from '{}': {}. JSON: {}",
            lib_path, e, json_str
        ))
    })?;

    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use arrow::array::{ArrayRef as VArrayRef, Int64Array};

    #[test]
    fn test_scalar_result_row_validation() {
        let arr: VArrayRef = std::sync::Arc::new(Int64Array::from(vec![1i64, 2, 3]));
        // Matching length passes through.
        let ok = super::validate_scalar_result_rows(std::sync::Arc::clone(&arr), 3, "f", "lib.so");
        assert!(ok.is_ok());
        // Wrong length is an error naming the counts, never a silent splice.
        let err = super::validate_scalar_result_rows(arr, 5, "f", "lib.so")
            .expect_err("length mismatch must error");
        let msg = err.to_string();
        assert!(msg.contains("returned 3 rows for 5 input rows"), "{msg}");
    }

    use super::*;

    // ==================== parse_lib_entrypoint tests ====================

    #[test]
    fn test_parse_lib_entrypoint_with_symbol() {
        let (path, symbol) = parse_lib_entrypoint("./mylib.so:double_val").unwrap();
        assert_eq!(path, "./mylib.so");
        assert_eq!(symbol, Some("double_val"));
    }

    #[test]
    fn test_parse_lib_entrypoint_without_symbol() {
        let (path, symbol) = parse_lib_entrypoint("./mylib.so").unwrap();
        assert_eq!(path, "./mylib.so");
        assert_eq!(symbol, None);
    }

    #[test]
    fn test_parse_lib_entrypoint_relative_path() {
        let (path, symbol) = parse_lib_entrypoint("libs/mylib.dylib:func_name").unwrap();
        assert_eq!(path, "libs/mylib.dylib");
        assert_eq!(symbol, Some("func_name"));
    }

    #[test]
    fn test_parse_lib_entrypoint_absolute_path() {
        let (path, symbol) = parse_lib_entrypoint("/usr/local/lib/mylib.so:my_func").unwrap();
        assert_eq!(path, "/usr/local/lib/mylib.so");
        assert_eq!(symbol, Some("my_func"));
    }

    #[test]
    fn test_parse_lib_entrypoint_empty() {
        assert!(parse_lib_entrypoint("").is_err());
    }

    #[test]
    fn test_parse_lib_entrypoint_empty_path() {
        let result = parse_lib_entrypoint(":symbol");
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("Path before ':' cannot be empty")
        );
    }

    #[test]
    fn test_parse_lib_entrypoint_empty_symbol() {
        let result = parse_lib_entrypoint("./mylib.so:");
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("Symbol after ':' cannot be empty")
        );
    }

    #[test]
    fn test_parse_lib_entrypoint_ipc_path() {
        let (path, symbol) = parse_lib_entrypoint("./my_func:double_val").unwrap();
        assert_eq!(path, "./my_func");
        assert_eq!(symbol, Some("double_val"));
    }

    // ==================== Integration tests with test cdylib ====================
    //
    // These tests require the test-lib-function cdylib to be built first.
    // Run: cd rust/bundlebase/tests/test_lib_function && cargo build

    /// Get the path to the test cdylib, building it if needed.
    fn test_lib_path() -> String {
        let manifest_dir = env!("CARGO_MANIFEST_DIR");
        let test_lib_dir = format!("{}/../bundlebase/tests/test_lib_function", manifest_dir);

        // Build the test library
        let status = std::process::Command::new("cargo")
            .arg("build")
            .current_dir(&test_lib_dir)
            .status()
            .expect("Failed to build test lib");
        assert!(status.success(), "Test lib build failed");

        #[cfg(target_os = "macos")]
        let lib_name = "libtest_lib_function.dylib";
        #[cfg(target_os = "linux")]
        let lib_name = "libtest_lib_function.so";
        #[cfg(target_os = "windows")]
        let lib_name = "test_lib_function.dll";

        format!("{}/target/debug/{}", test_lib_dir, lib_name)
    }

    #[test]
    fn test_merge_batch_uses_merge_symbol_when_present() {
        // bb-dvo.8: merge_batch must call <symbol>_merge when the library
        // exports it. merge_probe's merge adds a 1_000_000 marker per call,
        // so the result proves which C function ran.
        use datafusion::logical_expr::Accumulator;
        let path = test_lib_path();
        let mut acc =
            LibAccumulator::new(&path, "merge_probe", DataType::Int64).expect("accumulator");
        let input: ArrayRef = Arc::new(arrow::array::Int64Array::from(vec![1i64, 2, 3]));
        acc.update_batch(&[input]).expect("accumulate");

        let partial: ArrayRef = Arc::new(arrow::array::Int64Array::from(vec![10i64]));
        acc.merge_batch(&[partial]).expect("merge");

        let result = acc.evaluate().expect("evaluate");
        assert_eq!(
            result,
            datafusion::scalar::ScalarValue::Int64(Some(1_000_016)),
            "merge_batch must run the merge export, not the accumulate fallback"
        );
    }

    #[test]
    fn test_merge_batch_falls_back_to_accumulate() {
        // int_sum exports no merge symbol: the accumulate fallback applies
        // (correct for sum-style aggregates) with a one-time warning.
        use datafusion::logical_expr::Accumulator;
        let path = test_lib_path();
        let mut acc = LibAccumulator::new(&path, "int_sum", DataType::Int64).expect("accumulator");
        let input: ArrayRef = Arc::new(arrow::array::Int64Array::from(vec![1i64, 2, 3]));
        acc.update_batch(&[input]).expect("accumulate");
        let partial: ArrayRef = Arc::new(arrow::array::Int64Array::from(vec![10i64]));
        acc.merge_batch(&[partial]).expect("merge fallback");
        let result = acc.evaluate().expect("evaluate");
        assert_eq!(result, datafusion::scalar::ScalarValue::Int64(Some(16)));
    }

    #[test]
    fn test_load_library() {
        let path = test_lib_path();
        let lib = load_library(&path);
        assert!(lib.is_ok(), "Failed to load test lib: {:?}", lib.err());
    }

    #[test]
    fn test_invoke_lib_scalar_double_val() {
        let path = test_lib_path();
        let input: ArrayRef = Arc::new(arrow::array::Int64Array::from(vec![1, 2, 3, 4, 5]));
        let result = invoke_lib_scalar(
            &path,
            "double_val",
            std::slice::from_ref(&input),
            input.len(),
        )
        .unwrap();

        let int_result = result
            .as_any()
            .downcast_ref::<arrow::array::Int64Array>()
            .expect("Expected Int64Array");

        assert_eq!(int_result.values(), &[2, 4, 6, 8, 10]);
    }

    #[test]
    fn test_invoke_lib_scalar_double_val_with_nulls() {
        let path = test_lib_path();
        let input: ArrayRef = Arc::new(arrow::array::Int64Array::from(vec![
            Some(10),
            None,
            Some(30),
        ]));
        let result = invoke_lib_scalar(
            &path,
            "double_val",
            std::slice::from_ref(&input),
            input.len(),
        )
        .unwrap();

        let int_result = result
            .as_any()
            .downcast_ref::<arrow::array::Int64Array>()
            .expect("Expected Int64Array");

        use arrow::array::Array;
        assert_eq!(int_result.value(0), 20);
        assert!(int_result.to_data().is_null(1));
        assert_eq!(int_result.value(2), 60);
    }

    #[test]
    fn test_invoke_lib_scalar_symbol_not_found() {
        let path = test_lib_path();
        let input: ArrayRef = Arc::new(arrow::array::Int64Array::from(vec![1]));
        let result = invoke_lib_scalar(
            &path,
            "nonexistent_func",
            std::slice::from_ref(&input),
            input.len(),
        );
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("Symbol 'nonexistent_func' not found")
        );
    }

    #[test]
    fn test_lib_accumulator_sum() {
        use datafusion::logical_expr::Accumulator;

        let path = test_lib_path();
        let mut acc =
            LibAccumulator::new(&path, "int_sum", DataType::Int64).expect("create accumulator");

        let batch1: ArrayRef = Arc::new(arrow::array::Int64Array::from(vec![1, 2, 3]));
        acc.update_batch(&[batch1]).expect("accumulate batch 1");

        let batch2: ArrayRef = Arc::new(arrow::array::Int64Array::from(vec![4, 5]));
        acc.update_batch(&[batch2]).expect("accumulate batch 2");

        let result = acc.evaluate().expect("evaluate");
        match result {
            ScalarValue::Int64(Some(val)) => assert_eq!(val, 15),
            other => panic!("Expected Int64(15), got {:?}", other),
        }
    }

    #[test]
    fn test_load_lib_manifest() {
        let path = test_lib_path();
        let manifest = load_lib_manifest(&path).expect("load manifest");

        assert_eq!(manifest.functions.len(), 2);
        assert_eq!(manifest.functions[0].name, "double_val");
        assert_eq!(manifest.functions[0].kind, "scalar");
        assert_eq!(manifest.functions[1].name, "int_sum");
        assert_eq!(manifest.functions[1].kind, "aggregate");
    }
}
