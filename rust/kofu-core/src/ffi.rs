//! Optional C-ABI exports (`cdylib`) matching `native/kofu_native.cpp` signatures.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;

use crate::text::{clean_text, extract_json, sanitize_filename, strip_think_tags};

fn to_c_ptr(s: String) -> *mut c_char {
    // Replace any unexpected interior NULs defensively so CString::new never panics.
    let sanitized = if s.as_bytes().contains(&0) {
        s.replace('\0', "")
    } else {
        s
    };
    CString::new(sanitized)
        .expect("interior NULs stripped")
        .into_raw()
}

fn cstr_to_lossy(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // Safety: caller guarantees `ptr` is a valid NUL-terminated C string.
    let cstr = unsafe { CStr::from_ptr(ptr) };
    Some(cstr.to_string_lossy().into_owned())
}

/// Frees a string allocated by any `kofu_*` C-ABI function.
///
/// # Safety
/// `ptr` must be null or a pointer previously returned by a `kofu_*` function in this library.
#[no_mangle]
pub unsafe extern "C" fn kofu_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        drop(unsafe { CString::from_raw(ptr) });
    }
}

/// C-ABI wrapper for [`strip_think_tags`].
///
/// # Safety
/// `input` must be null or a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn kofu_strip_think_tags(input: *const c_char) -> *mut c_char {
    let out = match cstr_to_lossy(input) {
        Some(s) => strip_think_tags(&s),
        None => String::new(),
    };
    to_c_ptr(out)
}

/// C-ABI wrapper for [`extract_json`].
///
/// # Safety
/// `input` must be null or a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn kofu_extract_json(input: *const c_char) -> *mut c_char {
    let out = match cstr_to_lossy(input) {
        Some(s) => extract_json(&s),
        None => String::new(),
    };
    to_c_ptr(out)
}

/// C-ABI wrapper for [`clean_text`].
///
/// # Safety
/// `input` must be null or a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn kofu_clean_text(input: *const c_char) -> *mut c_char {
    let out = match cstr_to_lossy(input) {
        Some(s) => clean_text(&s),
        None => String::new(),
    };
    to_c_ptr(out)
}

/// C-ABI wrapper for [`sanitize_filename`].
///
/// # Safety
/// `input` must be null or a valid NUL-terminated C string.
#[no_mangle]
pub unsafe extern "C" fn kofu_sanitize_filename(input: *const c_char) -> *mut c_char {
    let out = match cstr_to_lossy(input) {
        Some(s) => sanitize_filename(&s),
        None => "documento_kofu".to_string(),
    };
    to_c_ptr(out)
}
