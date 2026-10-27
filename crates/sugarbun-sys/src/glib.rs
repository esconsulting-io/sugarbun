//! GLib JavaScriptCore API (`jsc/jsc.h`), javascriptcoregtk-6.0.
//!
//! Trimmed from the headers in `libjavascriptcoregtk-6.0-dev`
//! (`/usr/include/webkitgtk-6.0/jsc/`). Ownership follows the GObject
//! annotations: functions returning `JSCValue *` / `JSCContext *` /
//! `JSCException *` marked "transfer full" return a new reference that the
//! caller releases with [`g_object_unref`]. Strings marked "transfer full"
//! are released with [`g_free`].

use std::os::raw::{c_char, c_double, c_int, c_uint, c_void};

pub type gboolean = c_int;
pub type gpointer = *mut c_void;
pub type gsize = usize;
pub type gssize = isize;
pub type guint = c_uint;
pub type gint32 = i32;
pub type GType = gsize;
pub type GCallback = Option<unsafe extern "C" fn()>;
pub type GDestroyNotify = Option<unsafe extern "C" fn(data: gpointer)>;

#[repr(C)]
pub struct GPtrArray {
    pub pdata: *mut gpointer,
    pub len: guint,
}

#[repr(C)]
pub struct GBytes {
    _private: [u8; 0],
}

#[repr(C)]
pub struct JSCContext {
    _private: [u8; 0],
}
#[repr(C)]
pub struct JSCValue {
    _private: [u8; 0],
}
#[repr(C)]
pub struct JSCException {
    _private: [u8; 0],
}

/// `JSCTypedArrayType`.
pub type JSCTypedArrayType = c_int;
pub const JSC_TYPED_ARRAY_NONE: JSCTypedArrayType = 0;
pub const JSC_TYPED_ARRAY_UINT8: JSCTypedArrayType = 5;

/// Signature of a variadic host function created with
/// [`jsc_value_new_function_variadic`] and `return_type = jsc_value_get_type()`.
/// `args` holds borrowed `JSCValue *`. The return value is transfer full.
pub type JSCVariadicCallback =
    unsafe extern "C" fn(args: *mut GPtrArray, user_data: gpointer) -> *mut JSCValue;

unsafe extern "C" {
    // GLib / GObject
    pub fn g_free(mem: gpointer);
    pub fn g_object_ref(object: gpointer) -> gpointer;
    pub fn g_object_unref(object: gpointer);

    pub fn g_bytes_new(data: *const c_void, size: gsize) -> *mut GBytes;
    pub fn g_bytes_get_data(bytes: *mut GBytes, size: *mut gsize) -> *const c_void;
    pub fn g_bytes_unref(bytes: *mut GBytes);

    // JSCContext
    pub fn jsc_context_new() -> *mut JSCContext;
    /// Transfer none. The context running the current host function.
    pub fn jsc_context_get_current() -> *mut JSCContext;
    pub fn jsc_context_get_global_object(context: *mut JSCContext) -> *mut JSCValue;
    pub fn jsc_context_evaluate_with_source_uri(
        context: *mut JSCContext,
        code: *const c_char,
        length: gssize,
        uri: *const c_char,
        line_number: guint,
    ) -> *mut JSCValue;
    pub fn jsc_context_get_exception(context: *mut JSCContext) -> *mut JSCException;
    pub fn jsc_context_clear_exception(context: *mut JSCContext);
    pub fn jsc_context_throw_with_name(
        context: *mut JSCContext,
        error_name: *const c_char,
        error_message: *const c_char,
    );

    // JSCException (all strings are transfer none unless noted)
    pub fn jsc_exception_get_name(exception: *mut JSCException) -> *const c_char;
    pub fn jsc_exception_get_message(exception: *mut JSCException) -> *const c_char;
    pub fn jsc_exception_get_line_number(exception: *mut JSCException) -> guint;
    pub fn jsc_exception_get_column_number(exception: *mut JSCException) -> guint;
    pub fn jsc_exception_get_backtrace_string(exception: *mut JSCException) -> *const c_char;

    // JSCValue
    pub fn jsc_value_get_type() -> GType;
    /// Transfer none.
    pub fn jsc_value_get_context(value: *mut JSCValue) -> *mut JSCContext;
    pub fn jsc_value_new_undefined(context: *mut JSCContext) -> *mut JSCValue;
    pub fn jsc_value_new_null(context: *mut JSCContext) -> *mut JSCValue;
    pub fn jsc_value_new_boolean(context: *mut JSCContext, value: gboolean) -> *mut JSCValue;
    pub fn jsc_value_new_number(context: *mut JSCContext, number: c_double) -> *mut JSCValue;
    pub fn jsc_value_new_string(context: *mut JSCContext, string: *const c_char) -> *mut JSCValue;
    /// `bytes` is UTF-8 and may contain NUL.
    pub fn jsc_value_new_string_from_bytes(
        context: *mut JSCContext,
        bytes: *mut GBytes,
    ) -> *mut JSCValue;
    pub fn jsc_value_new_from_json(context: *mut JSCContext, json: *const c_char) -> *mut JSCValue;
    pub fn jsc_value_new_function_variadic(
        context: *mut JSCContext,
        name: *const c_char,
        callback: GCallback,
        user_data: gpointer,
        destroy_notify: GDestroyNotify,
        return_type: GType,
    ) -> *mut JSCValue;
    pub fn jsc_value_new_typed_array(
        context: *mut JSCContext,
        type_: JSCTypedArrayType,
        length: gsize,
    ) -> *mut JSCValue;

    pub fn jsc_value_is_undefined(value: *mut JSCValue) -> gboolean;
    pub fn jsc_value_is_null(value: *mut JSCValue) -> gboolean;
    pub fn jsc_value_is_boolean(value: *mut JSCValue) -> gboolean;
    pub fn jsc_value_is_number(value: *mut JSCValue) -> gboolean;
    pub fn jsc_value_is_string(value: *mut JSCValue) -> gboolean;
    pub fn jsc_value_is_object(value: *mut JSCValue) -> gboolean;
    pub fn jsc_value_is_function(value: *mut JSCValue) -> gboolean;
    pub fn jsc_value_is_typed_array(value: *mut JSCValue) -> gboolean;

    pub fn jsc_value_to_boolean(value: *mut JSCValue) -> gboolean;
    pub fn jsc_value_to_double(value: *mut JSCValue) -> c_double;
    pub fn jsc_value_to_int32(value: *mut JSCValue) -> gint32;
    /// Transfer full, free with [`g_free`].
    pub fn jsc_value_to_string(value: *mut JSCValue) -> *mut c_char;
    /// Transfer full, free with [`g_bytes_unref`]. UTF-8, may contain NUL.
    pub fn jsc_value_to_string_as_bytes(value: *mut JSCValue) -> *mut GBytes;
    /// Transfer full, free with [`g_free`]. NULL when the value has no JSON form.
    pub fn jsc_value_to_json(value: *mut JSCValue, indent: guint) -> *mut c_char;

    pub fn jsc_value_object_get_property(
        value: *mut JSCValue,
        name: *const c_char,
    ) -> *mut JSCValue;
    pub fn jsc_value_object_set_property(
        value: *mut JSCValue,
        name: *const c_char,
        property: *mut JSCValue,
    );
    pub fn jsc_value_function_callv(
        value: *mut JSCValue,
        n_parameters: guint,
        parameters: *mut *mut JSCValue,
    ) -> *mut JSCValue;

    pub fn jsc_value_typed_array_get_type(value: *mut JSCValue) -> JSCTypedArrayType;
    /// Pointer to the first element of the view (byte offset applied).
    pub fn jsc_value_typed_array_get_data(value: *mut JSCValue, length: *mut gsize) -> gpointer;
    /// Size of the view in bytes.
    pub fn jsc_value_typed_array_get_size(value: *mut JSCValue) -> gsize;
}
