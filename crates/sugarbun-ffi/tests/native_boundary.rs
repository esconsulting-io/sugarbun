//! In-process C ABI ownership checks, usable under ASan without a worker/cgroup.
use std::ffi::{CStr, CString};
use std::ptr;
use sugarbun_ffi::*;

#[test]
fn inspection_allocations_and_errors_are_owned_by_the_caller() {
    let source = CString::new("export function greet(name: string) { return name; }").unwrap();
    let filename = CString::new("tool.ts").unwrap();
    for _ in 0..64 {
        let mut json = ptr::null_mut();
        let mut error = ptr::null_mut();
        // SAFETY: inputs stay alive through the call; each returned allocation
        // is read while live and released exactly once with its matching API.
        unsafe {
            assert_eq!(
                sugarbun_inspect_source(
                    source.as_ptr(),
                    filename.as_ptr(),
                    ptr::null(),
                    &mut json,
                    &mut error
                ),
                SUGARBUN_OK
            );
            assert!(error.is_null());
            let value: serde_json::Value =
                serde_json::from_slice(CStr::from_ptr(json).to_bytes()).unwrap();
            assert_eq!(value["tools"][0]["export_name"], "greet");
            sugarbun_string_free(json);
            assert_eq!(
                sugarbun_inspect_source(
                    ptr::null(),
                    filename.as_ptr(),
                    ptr::null(),
                    &mut json,
                    &mut error
                ),
                SUGARBUN_ERR_INVALID
            );
            assert!(json.is_null());
            assert!(!error.is_null());
            assert!(!CStr::from_ptr(error).to_bytes().is_empty());
            sugarbun_string_free(error);
            sugarbun_string_free(ptr::null_mut());
            sugarbun_artifact_free(ptr::null_mut());
            sugarbun_engine_free(ptr::null_mut());
        }
    }
}

#[test]
fn artifact_buffers_and_nested_strings_have_matching_destructors() {
    let source = CString::new("export function greet(name: string) { return name; }").unwrap();
    let filename = CString::new("tool.ts").unwrap();
    for _ in 0..8 {
        let mut artifact = ptr::null_mut();
        let mut error = ptr::null_mut();
        // SAFETY: the artifact owns all exposed buffers until artifact_free.
        // No nested pointer is freed separately or used after that call.
        unsafe {
            assert_eq!(
                sugarbun_bundle_source(
                    source.as_ptr(),
                    filename.as_ptr(),
                    true,
                    ptr::null(),
                    &mut artifact,
                    &mut error
                ),
                SUGARBUN_OK
            );
            assert!(error.is_null());
            assert!(!artifact.is_null());
            let artifact_ref = &*artifact;
            assert_eq!(artifact_ref.version, SUGARBUN_ABI_VERSION);
            let bytes = std::slice::from_raw_parts(artifact_ref.bytes, artifact_ref.bytes_len);
            let parsed = sugarbun::artifact::parse_sugar(bytes, "ffi.sugar").unwrap();
            assert_eq!(parsed.tools.unwrap()[0].export_name, "greet");
            assert!(!CStr::from_ptr(artifact_ref.code).to_bytes().is_empty());
            assert_eq!(CStr::from_ptr(artifact_ref.hash).to_bytes().len(), 64);
            sugarbun_artifact_free(artifact);
        }
    }
}
