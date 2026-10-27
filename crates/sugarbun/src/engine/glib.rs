//! Linux backend over the GLib JavaScriptCore API.

use std::ffi::{CStr, CString, c_void};
use std::mem::ManuallyDrop;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;

use sugarbun_sys::glib as sys;

use super::{Context, HostFn, JsError, Throw, Value};

pub struct RawContext {
    ptr: *mut sys::JSCContext,
    owned: bool,
}

impl RawContext {
    pub fn new() -> Result<Self, String> {
        let ptr = unsafe { sys::jsc_context_new() };
        if ptr.is_null() {
            return Err("jsc_context_new returned NULL".into());
        }
        Ok(RawContext { ptr, owned: true })
    }
}

impl Drop for RawContext {
    fn drop(&mut self) {
        if self.owned {
            unsafe { sys::g_object_unref(self.ptr.cast()) }
        }
    }
}

/// An owned reference to a `JSCValue`.
pub struct RawValue {
    ptr: *mut sys::JSCValue,
}

impl Drop for RawValue {
    fn drop(&mut self) {
        unsafe { sys::g_object_unref(self.ptr.cast()) }
    }
}

fn own(ptr: *mut sys::JSCValue) -> RawValue {
    assert!(!ptr.is_null(), "JavaScriptCore returned a NULL value");
    RawValue { ptr }
}

fn cstring(s: &str) -> CString {
    CString::new(s.replace('\0', "\u{FFFD}")).expect("NUL bytes were replaced")
}

unsafe fn opt_str(p: *const std::os::raw::c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

/// Take and clear the pending exception, if any.
fn take_exception(ctx: *mut sys::JSCContext) -> Option<JsError> {
    unsafe {
        let exc = sys::jsc_context_get_exception(ctx);
        if exc.is_null() {
            return None;
        }
        let err = JsError {
            name: opt_str(sys::jsc_exception_get_name(exc)),
            message: opt_str(sys::jsc_exception_get_message(exc)),
            line: sys::jsc_exception_get_line_number(exc),
            column: sys::jsc_exception_get_column_number(exc),
            stack: opt_str(sys::jsc_exception_get_backtrace_string(exc)),
        };
        sys::jsc_context_clear_exception(ctx);
        Some(err)
    }
}

pub fn eval(ctx: &RawContext, code: &str, source_url: &str) -> Result<RawValue, JsError> {
    let url = cstring(source_url);
    let v = unsafe {
        sys::jsc_context_evaluate_with_source_uri(
            ctx.ptr,
            code.as_ptr().cast(),
            code.len() as isize,
            url.as_ptr(),
            1,
        )
    };
    if let Some(e) = take_exception(ctx.ptr) {
        if !v.is_null() {
            drop(own(v));
        }
        return Err(e);
    }
    Ok(own(v))
}

pub fn global(ctx: &RawContext) -> RawValue {
    own(unsafe { sys::jsc_context_get_global_object(ctx.ptr) })
}

pub fn undefined(ctx: &RawContext) -> RawValue {
    own(unsafe { sys::jsc_value_new_undefined(ctx.ptr) })
}

pub fn null(ctx: &RawContext) -> RawValue {
    own(unsafe { sys::jsc_value_new_null(ctx.ptr) })
}

pub fn boolean(ctx: &RawContext, b: bool) -> RawValue {
    own(unsafe { sys::jsc_value_new_boolean(ctx.ptr, b as i32) })
}

pub fn number(ctx: &RawContext, n: f64) -> RawValue {
    own(unsafe { sys::jsc_value_new_number(ctx.ptr, n) })
}

pub fn string(ctx: &RawContext, s: &str) -> RawValue {
    unsafe {
        let bytes = sys::g_bytes_new(s.as_ptr().cast(), s.len());
        let v = sys::jsc_value_new_string_from_bytes(ctx.ptr, bytes);
        sys::g_bytes_unref(bytes);
        own(v)
    }
}

pub fn from_json(ctx: &RawContext, json: &str) -> Result<RawValue, JsError> {
    let c = CString::new(json).map_err(|_| JsError {
        name: "SyntaxError".into(),
        message: "JSON contains a NUL byte".into(),
        line: 0,
        column: 0,
        stack: String::new(),
    })?;
    let v = unsafe { sys::jsc_value_new_from_json(ctx.ptr, c.as_ptr()) };
    if let Some(e) = take_exception(ctx.ptr) {
        if !v.is_null() {
            drop(own(v));
        }
        return Err(e);
    }
    if v.is_null() {
        return Err(JsError {
            name: "SyntaxError".into(),
            message: "invalid JSON".into(),
            line: 0,
            column: 0,
            stack: String::new(),
        });
    }
    Ok(own(v))
}

pub fn bytes(ctx: &RawContext, data: &[u8]) -> Result<RawValue, JsError> {
    unsafe {
        let v = sys::jsc_value_new_typed_array(ctx.ptr, sys::JSC_TYPED_ARRAY_UINT8, data.len());
        if let Some(e) = take_exception(ctx.ptr) {
            if !v.is_null() {
                drop(own(v));
            }
            return Err(e);
        }
        let v = own(v);
        if !data.is_empty() {
            let mut len = 0usize;
            let p = sys::jsc_value_typed_array_get_data(v.ptr, &mut len);
            assert!(!p.is_null() && len == data.len());
            ptr::copy_nonoverlapping(data.as_ptr(), p.cast::<u8>(), data.len());
        }
        Ok(v)
    }
}

unsafe extern "C" fn trampoline(
    args: *mut sys::GPtrArray,
    user_data: sys::gpointer,
) -> *mut sys::JSCValue {
    unsafe {
        let f = &*(user_data as *const HostFn);
        let ctx_ptr = sys::jsc_context_get_current();
        let ctx = ManuallyDrop::new(Context {
            raw: RawContext {
                ptr: ctx_ptr,
                owned: false,
            },
            _not_send: std::marker::PhantomData,
        });
        let ctx_ref: &Context = &ctx;
        let mut values = Vec::new();
        if !args.is_null() {
            let arr = &*args;
            for i in 0..arr.len as usize {
                let p = *arr.pdata.add(i) as *mut sys::JSCValue;
                sys::g_object_ref(p.cast());
                values.push(Value {
                    raw: RawValue { ptr: p },
                    ctx: ctx_ref,
                });
            }
        }
        let outcome = catch_unwind(AssertUnwindSafe(|| f(ctx_ref, &values)));
        drop(values);
        let throw = match outcome {
            Ok(Ok(v)) => {
                let v = ManuallyDrop::new(v);
                return v.raw.ptr;
            }
            Ok(Err(t)) => t,
            Err(_) => Throw::error("host function panicked"),
        };
        let name = cstring(throw.name);
        let msg = cstring(&throw.message);
        sys::jsc_context_throw_with_name(ctx_ptr, name.as_ptr(), msg.as_ptr());
        sys::jsc_value_new_undefined(ctx_ptr)
    }
}

unsafe extern "C" fn destroy_host_fn(data: sys::gpointer) {
    drop(unsafe { Box::from_raw(data as *mut HostFn) });
}

pub fn function(ctx: &RawContext, name: &str, f: HostFn) -> RawValue {
    let name = cstring(name);
    let data = Box::into_raw(Box::new(f)) as *mut c_void;
    let cb: unsafe extern "C" fn(*mut sys::GPtrArray, sys::gpointer) -> *mut sys::JSCValue =
        trampoline;
    unsafe {
        own(sys::jsc_value_new_function_variadic(
            ctx.ptr,
            name.as_ptr(),
            Some(std::mem::transmute::<
                unsafe extern "C" fn(*mut sys::GPtrArray, sys::gpointer) -> *mut sys::JSCValue,
                unsafe extern "C" fn(),
            >(cb)),
            data,
            Some(destroy_host_fn),
            sys::jsc_value_get_type(),
        ))
    }
}

pub fn is_undefined(v: &RawValue) -> bool {
    unsafe { sys::jsc_value_is_undefined(v.ptr) != 0 }
}
pub fn is_null(v: &RawValue) -> bool {
    unsafe { sys::jsc_value_is_null(v.ptr) != 0 }
}
pub fn is_boolean(v: &RawValue) -> bool {
    unsafe { sys::jsc_value_is_boolean(v.ptr) != 0 }
}
pub fn is_number(v: &RawValue) -> bool {
    unsafe { sys::jsc_value_is_number(v.ptr) != 0 }
}
pub fn is_string(v: &RawValue) -> bool {
    unsafe { sys::jsc_value_is_string(v.ptr) != 0 }
}
pub fn is_object(v: &RawValue) -> bool {
    unsafe { sys::jsc_value_is_object(v.ptr) != 0 }
}
pub fn is_function(v: &RawValue) -> bool {
    unsafe { sys::jsc_value_is_function(v.ptr) != 0 }
}
pub fn to_bool(v: &RawValue) -> bool {
    unsafe { sys::jsc_value_to_boolean(v.ptr) != 0 }
}
pub fn to_number(v: &RawValue) -> f64 {
    unsafe { sys::jsc_value_to_double(v.ptr) }
}

pub fn to_string(v: &RawValue) -> String {
    unsafe {
        let b = sys::jsc_value_to_string_as_bytes(v.ptr);
        let ctx = sys::jsc_value_get_context(v.ptr);
        let _ = take_exception(ctx);
        if b.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        let p = sys::g_bytes_get_data(b, &mut len);
        let s = if p.is_null() || len == 0 {
            String::new()
        } else {
            String::from_utf8_lossy(std::slice::from_raw_parts(p.cast::<u8>(), len)).into_owned()
        };
        sys::g_bytes_unref(b);
        s
    }
}

pub fn to_json(v: &RawValue) -> Option<String> {
    unsafe {
        let p = sys::jsc_value_to_json(v.ptr, 0);
        let ctx = sys::jsc_value_get_context(v.ptr);
        let _ = take_exception(ctx);
        if p.is_null() {
            return None;
        }
        let s = CStr::from_ptr(p).to_string_lossy().into_owned();
        sys::g_free(p.cast());
        Some(s)
    }
}

pub fn uint8_bytes(v: &RawValue) -> Option<Vec<u8>> {
    unsafe {
        if sys::jsc_value_is_typed_array(v.ptr) == 0
            || sys::jsc_value_typed_array_get_type(v.ptr) != sys::JSC_TYPED_ARRAY_UINT8
        {
            return None;
        }
        let size = sys::jsc_value_typed_array_get_size(v.ptr);
        if size == 0 {
            return Some(Vec::new());
        }
        let mut len = 0usize;
        let p = sys::jsc_value_typed_array_get_data(v.ptr, &mut len);
        if p.is_null() {
            return None;
        }
        Some(std::slice::from_raw_parts(p.cast::<u8>(), size).to_vec())
    }
}

pub fn get(v: &RawValue, name: &str) -> RawValue {
    let n = cstring(name);
    unsafe {
        let r = sys::jsc_value_object_get_property(v.ptr, n.as_ptr());
        let ctx = sys::jsc_value_get_context(v.ptr);
        let _ = take_exception(ctx);
        if r.is_null() {
            own(sys::jsc_value_new_undefined(ctx))
        } else {
            own(r)
        }
    }
}

pub fn set(v: &RawValue, name: &str, value: &RawValue) {
    let n = cstring(name);
    unsafe {
        sys::jsc_value_object_set_property(v.ptr, n.as_ptr(), value.ptr);
        let _ = take_exception(sys::jsc_value_get_context(v.ptr));
    }
}

pub fn call(ctx: &RawContext, f: &RawValue, args: &[&RawValue]) -> Result<RawValue, JsError> {
    let mut ptrs: Vec<*mut sys::JSCValue> = args.iter().map(|a| a.ptr).collect();
    let r = unsafe {
        sys::jsc_value_function_callv(
            f.ptr,
            ptrs.len() as u32,
            if ptrs.is_empty() {
                ptr::null_mut()
            } else {
                ptrs.as_mut_ptr()
            },
        )
    };
    if let Some(e) = take_exception(ctx.ptr) {
        if !r.is_null() {
            drop(own(r));
        }
        return Err(e);
    }
    if r.is_null() {
        return Ok(undefined(ctx));
    }
    Ok(own(r))
}
