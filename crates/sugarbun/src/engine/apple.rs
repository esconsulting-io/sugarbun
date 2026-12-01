//! C-API backend: the macOS system framework, and Android `libjsc.so`.
//!
//! The macOS build is tested in CI on GitHub's `macos-14` runner. The
//! Android build links jsc-android; see `docs/android.md`.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::sync::OnceLock;

use sugarbun_sys::apple as sys;

use super::{Context, HostFn, JsError, Throw, Value};

pub struct RawContext {
    ctx: sys::JSGlobalContextRef,
    owned: bool,
}

impl RawContext {
    pub fn new() -> Result<Self, String> {
        #[cfg(target_os = "android")]
        crate::jsc_heap::install_default();
        let ctx = unsafe { sys::JSGlobalContextCreate(ptr::null_mut()) };
        if ctx.is_null() {
            return Err("JSGlobalContextCreate returned NULL".into());
        }
        Ok(RawContext { ctx, owned: true })
    }
}

impl Drop for RawContext {
    fn drop(&mut self) {
        if self.owned {
            unsafe { sys::JSGlobalContextRelease(self.ctx) }
        }
    }
}

#[cfg(target_os = "android")]
pub fn set_execution_time_limit(ctx: &RawContext, seconds: f64) {
    if !(seconds.is_finite() && seconds > 0.0) {
        return;
    }
    unsafe extern "C" fn stop(_ctx: sys::JSContextRef, _data: *mut c_void) -> bool {
        true
    }
    unsafe {
        let group = sys::JSContextGetGroup(ctx.ctx);
        if group.is_null() {
            return;
        }
        sys::JSContextGroupSetExecutionTimeLimit(group, seconds, Some(stop), ptr::null_mut());
    }
}

/// A protected `JSValueRef`.
pub struct RawValue {
    ctx: sys::JSContextRef,
    v: sys::JSValueRef,
}

impl Drop for RawValue {
    fn drop(&mut self) {
        unsafe { sys::JSValueUnprotect(self.ctx, self.v) }
    }
}

fn own(ctx: sys::JSContextRef, v: sys::JSValueRef) -> RawValue {
    assert!(!v.is_null(), "JavaScriptCore returned a NULL value");
    unsafe { sys::JSValueProtect(ctx, v) };
    RawValue { ctx, v }
}

struct JsStr(sys::JSStringRef);

impl JsStr {
    fn new(s: &str) -> Self {
        let utf16: Vec<u16> = s.encode_utf16().collect();
        JsStr(unsafe { sys::JSStringCreateWithCharacters(utf16.as_ptr(), utf16.len()) })
    }
    fn to_utf8_lossy(&self) -> String {
        unsafe {
            let len = sys::JSStringGetLength(self.0);
            if len == 0 {
                return String::new();
            }
            let p = sys::JSStringGetCharactersPtr(self.0);
            String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
        }
    }
}

impl Drop for JsStr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { sys::JSStringRelease(self.0) }
        }
    }
}

fn value_to_string(ctx: sys::JSContextRef, v: sys::JSValueRef) -> String {
    let mut exc: sys::JSValueRef = ptr::null();
    let s = unsafe { sys::JSValueToStringCopy(ctx, v, &mut exc) };
    if s.is_null() {
        return String::new();
    }
    JsStr(s).to_utf8_lossy()
}

fn get_prop(ctx: sys::JSContextRef, obj: sys::JSValueRef, name: &str) -> sys::JSValueRef {
    unsafe {
        if !sys::JSValueIsObject(ctx, obj) {
            return sys::JSValueMakeUndefined(ctx);
        }
        let mut exc: sys::JSValueRef = ptr::null();
        let o = sys::JSValueToObject(ctx, obj, &mut exc);
        let n = JsStr::new(name);
        let r = sys::JSObjectGetProperty(ctx, o, n.0, &mut exc);
        if r.is_null() || !exc.is_null() {
            sys::JSValueMakeUndefined(ctx)
        } else {
            r
        }
    }
}

fn exception_to_error(ctx: sys::JSContextRef, exc: sys::JSValueRef) -> JsError {
    unsafe {
        if !sys::JSValueIsObject(ctx, exc) {
            return JsError {
                name: String::new(),
                message: value_to_string(ctx, exc),
                line: 0,
                column: 0,
                stack: String::new(),
            };
        }
        let num = |name: &str| {
            let v = get_prop(ctx, exc, name);
            if sys::JSValueIsNumber(ctx, v) {
                let mut e: sys::JSValueRef = ptr::null();
                sys::JSValueToNumber(ctx, v, &mut e) as u32
            } else {
                0
            }
        };
        let s = |name: &str| {
            let v = get_prop(ctx, exc, name);
            if sys::JSValueIsUndefined(ctx, v) {
                String::new()
            } else {
                value_to_string(ctx, v)
            }
        };
        JsError {
            name: s("name"),
            message: s("message"),
            line: num("line"),
            column: num("column"),
            stack: s("stack"),
        }
    }
}

pub fn eval(ctx: &RawContext, code: &str, source_url: &str) -> Result<RawValue, JsError> {
    let script = JsStr::new(code);
    let url = JsStr::new(source_url);
    let mut exc: sys::JSValueRef = ptr::null();
    let v =
        unsafe { sys::JSEvaluateScript(ctx.ctx, script.0, ptr::null_mut(), url.0, 1, &mut exc) };
    if !exc.is_null() {
        return Err(exception_to_error(ctx.ctx, exc));
    }
    Ok(own(ctx.ctx, v))
}

pub fn global(ctx: &RawContext) -> RawValue {
    own(ctx.ctx, unsafe { sys::JSContextGetGlobalObject(ctx.ctx) }
        as sys::JSValueRef)
}

pub fn undefined(ctx: &RawContext) -> RawValue {
    own(ctx.ctx, unsafe { sys::JSValueMakeUndefined(ctx.ctx) })
}

pub fn null(ctx: &RawContext) -> RawValue {
    own(ctx.ctx, unsafe { sys::JSValueMakeNull(ctx.ctx) })
}

pub fn boolean(ctx: &RawContext, b: bool) -> RawValue {
    own(ctx.ctx, unsafe { sys::JSValueMakeBoolean(ctx.ctx, b) })
}

pub fn number(ctx: &RawContext, n: f64) -> RawValue {
    own(ctx.ctx, unsafe { sys::JSValueMakeNumber(ctx.ctx, n) })
}

pub fn string(ctx: &RawContext, s: &str) -> RawValue {
    let js = JsStr::new(s);
    own(ctx.ctx, unsafe { sys::JSValueMakeString(ctx.ctx, js.0) })
}

pub fn from_json(ctx: &RawContext, json: &str) -> Result<RawValue, JsError> {
    let js = JsStr::new(json);
    let v = unsafe { sys::JSValueMakeFromJSONString(ctx.ctx, js.0) };
    if v.is_null() {
        return Err(JsError {
            name: "SyntaxError".into(),
            message: "invalid JSON".into(),
            line: 0,
            column: 0,
            stack: String::new(),
        });
    }
    Ok(own(ctx.ctx, v))
}

pub fn bytes(ctx: &RawContext, data: &[u8]) -> Result<RawValue, JsError> {
    unsafe {
        let mut exc: sys::JSValueRef = ptr::null();
        let o = sys::JSObjectMakeTypedArray(
            ctx.ctx,
            sys::kJSTypedArrayTypeUint8Array,
            data.len(),
            &mut exc,
        );
        if !exc.is_null() || o.is_null() {
            return Err(exception_to_error(ctx.ctx, exc));
        }
        let v = own(ctx.ctx, o as sys::JSValueRef);
        if !data.is_empty() {
            let p = sys::JSObjectGetTypedArrayBytesPtr(ctx.ctx, o, &mut exc);
            assert!(!p.is_null());
            ptr::copy_nonoverlapping(data.as_ptr(), p.cast::<u8>(), data.len());
        }
        Ok(v)
    }
}

struct ClassPtr(sys::JSClassRef);
unsafe impl Send for ClassPtr {}
unsafe impl Sync for ClassPtr {}

fn host_class() -> sys::JSClassRef {
    static CLASS: OnceLock<ClassPtr> = OnceLock::new();
    CLASS
        .get_or_init(|| {
            let name = c"SugarbunHostFunction";
            let def = sys::JSClassDefinition {
                version: 0,
                attributes: sys::kJSClassAttributeNone,
                className: name.as_ptr(),
                parentClass: ptr::null_mut(),
                staticValues: ptr::null(),
                staticFunctions: ptr::null(),
                initialize: None,
                finalize: Some(finalize_host_fn),
                hasProperty: ptr::null(),
                getProperty: ptr::null(),
                setProperty: ptr::null(),
                deleteProperty: ptr::null(),
                getPropertyNames: ptr::null(),
                callAsFunction: Some(trampoline),
                callAsConstructor: ptr::null(),
                hasInstance: ptr::null(),
                convertToType: ptr::null(),
            };
            ClassPtr(unsafe { sys::JSClassCreate(&def) })
        })
        .0
}

unsafe extern "C" fn finalize_host_fn(object: sys::JSObjectRef) {
    unsafe {
        let p = sys::JSObjectGetPrivate(object);
        if !p.is_null() {
            drop(Box::from_raw(p as *mut HostFn));
        }
    }
}

fn make_throw(ctx: sys::JSContextRef, t: &Throw) -> sys::JSValueRef {
    unsafe {
        let global = sys::JSContextGetGlobalObject(ctx) as sys::JSValueRef;
        let ctor = get_prop(ctx, global, t.name);
        let msg = JsStr::new(&t.message);
        let args = [sys::JSValueMakeString(ctx, msg.0)];
        let mut exc: sys::JSValueRef = ptr::null();
        if sys::JSValueIsObject(ctx, ctor) {
            let c = sys::JSValueToObject(ctx, ctor, &mut exc);
            let e = sys::JSObjectCallAsConstructor(ctx, c, 1, args.as_ptr(), &mut exc);
            if !e.is_null() && exc.is_null() {
                return e as sys::JSValueRef;
            }
        }
        // Not a global constructor (PermissionDenied, OperationError, ...):
        // a plain Error carrying the name, as on the GLib backend.
        let e = sys::JSObjectMakeError(ctx, 1, args.as_ptr(), &mut exc);
        let name_key = JsStr::new("name");
        let name_val = JsStr::new(t.name);
        sys::JSObjectSetProperty(
            ctx,
            e,
            name_key.0,
            sys::JSValueMakeString(ctx, name_val.0),
            sys::kJSPropertyAttributeNone,
            &mut exc,
        );
        e as sys::JSValueRef
    }
}

unsafe extern "C" fn trampoline(
    ctx: sys::JSContextRef,
    function: sys::JSObjectRef,
    _this: sys::JSObjectRef,
    argc: usize,
    argv: *const sys::JSValueRef,
    exception: *mut sys::JSValueRef,
) -> sys::JSValueRef {
    unsafe {
        let f = &*(sys::JSObjectGetPrivate(function) as *const HostFn);
        let global_ctx = sys::JSContextGetGlobalContext(ctx);
        let context = ManuallyDrop::new(Context {
            raw: RawContext {
                ctx: global_ctx,
                owned: false,
            },
            _not_send: std::marker::PhantomData,
        });
        let cref: &Context = &context;
        let mut values = Vec::with_capacity(argc);
        for i in 0..argc {
            values.push(Value {
                raw: own(global_ctx, *argv.add(i)),
                ctx: cref,
            });
        }
        let outcome = catch_unwind(AssertUnwindSafe(|| f(cref, &values)));
        drop(values);
        let throw = match outcome {
            Ok(Ok(v)) => {
                // Unprotecting and returning is safe: nothing allocates in between.
                let r = v.raw.v;
                drop(v);
                return r;
            }
            Ok(Err(t)) => t,
            Err(_) => Throw::error("host function panicked"),
        };
        if !exception.is_null() {
            *exception = make_throw(ctx, &throw);
        }
        sys::JSValueMakeUndefined(ctx)
    }
}

pub fn function(ctx: &RawContext, _name: &str, f: HostFn) -> RawValue {
    let data = Box::into_raw(Box::new(f)) as *mut c_void;
    let o = unsafe { sys::JSObjectMake(ctx.ctx, host_class(), data) };
    own(ctx.ctx, o as sys::JSValueRef)
}

pub fn is_undefined(v: &RawValue) -> bool {
    unsafe { sys::JSValueIsUndefined(v.ctx, v.v) }
}
pub fn is_null(v: &RawValue) -> bool {
    unsafe { sys::JSValueIsNull(v.ctx, v.v) }
}
pub fn is_boolean(v: &RawValue) -> bool {
    unsafe { sys::JSValueIsBoolean(v.ctx, v.v) }
}
pub fn is_number(v: &RawValue) -> bool {
    unsafe { sys::JSValueIsNumber(v.ctx, v.v) }
}
pub fn is_string(v: &RawValue) -> bool {
    unsafe { sys::JSValueIsString(v.ctx, v.v) }
}
pub fn is_object(v: &RawValue) -> bool {
    unsafe { sys::JSValueIsObject(v.ctx, v.v) }
}
pub fn is_function(v: &RawValue) -> bool {
    unsafe {
        if !sys::JSValueIsObject(v.ctx, v.v) {
            return false;
        }
        let mut exc: sys::JSValueRef = ptr::null();
        let o = sys::JSValueToObject(v.ctx, v.v, &mut exc);
        !o.is_null() && sys::JSObjectIsFunction(v.ctx, o)
    }
}
pub fn to_bool(v: &RawValue) -> bool {
    unsafe { sys::JSValueToBoolean(v.ctx, v.v) }
}
pub fn to_number(v: &RawValue) -> f64 {
    let mut exc: sys::JSValueRef = ptr::null();
    unsafe { sys::JSValueToNumber(v.ctx, v.v, &mut exc) }
}
pub fn to_string(v: &RawValue) -> String {
    value_to_string(v.ctx, v.v)
}

pub fn to_json(v: &RawValue) -> Option<String> {
    let mut exc: sys::JSValueRef = ptr::null();
    let s = unsafe { sys::JSValueCreateJSONString(v.ctx, v.v, 0, &mut exc) };
    if s.is_null() || !exc.is_null() {
        if !s.is_null() {
            drop(JsStr(s));
        }
        return None;
    }
    Some(JsStr(s).to_utf8_lossy())
}

pub fn uint8_bytes(v: &RawValue) -> Option<Vec<u8>> {
    unsafe {
        let mut exc: sys::JSValueRef = ptr::null();
        if sys::JSValueGetTypedArrayType(v.ctx, v.v, &mut exc) != sys::kJSTypedArrayTypeUint8Array {
            return None;
        }
        let o = sys::JSValueToObject(v.ctx, v.v, &mut exc);
        if sys::JSObjectGetTypedArrayByteOffset(v.ctx, o, &mut exc) != 0 {
            return None;
        }
        let len = sys::JSObjectGetTypedArrayByteLength(v.ctx, o, &mut exc);
        if len == 0 {
            return Some(Vec::new());
        }
        let p = sys::JSObjectGetTypedArrayBytesPtr(v.ctx, o, &mut exc);
        if p.is_null() {
            return None;
        }
        Some(std::slice::from_raw_parts(p.cast::<u8>(), len).to_vec())
    }
}

pub fn get(v: &RawValue, name: &str) -> RawValue {
    own(v.ctx, get_prop(v.ctx, v.v, name))
}

pub fn set(v: &RawValue, name: &str, value: &RawValue) {
    unsafe {
        if !sys::JSValueIsObject(v.ctx, v.v) {
            return;
        }
        let mut exc: sys::JSValueRef = ptr::null();
        let o = sys::JSValueToObject(v.ctx, v.v, &mut exc);
        let n = JsStr::new(name);
        sys::JSObjectSetProperty(
            v.ctx,
            o,
            n.0,
            value.v,
            sys::kJSPropertyAttributeNone,
            &mut exc,
        );
    }
}

pub fn call(ctx: &RawContext, f: &RawValue, args: &[&RawValue]) -> Result<RawValue, JsError> {
    unsafe {
        let mut exc: sys::JSValueRef = ptr::null();
        let o = sys::JSValueToObject(ctx.ctx, f.v, &mut exc);
        if o.is_null() || !exc.is_null() {
            return Err(exception_to_error(ctx.ctx, exc));
        }
        let argv: Vec<sys::JSValueRef> = args.iter().map(|a| a.v).collect();
        let r = sys::JSObjectCallAsFunction(
            ctx.ctx,
            o,
            ptr::null_mut(),
            argv.len(),
            if argv.is_empty() {
                ptr::null()
            } else {
                argv.as_ptr()
            },
            &mut exc,
        );
        if !exc.is_null() {
            return Err(exception_to_error(ctx.ctx, exc));
        }
        if r.is_null() {
            return Ok(undefined(ctx));
        }
        Ok(own(ctx.ctx, r))
    }
}
