//! JavaScriptCore C API (`JavaScriptCore/JavaScript.h`) from the macOS
//! system framework.
//!
//! Trimmed from `JSBase.h`, `JSContextRef.h`, `JSObjectRef.h`,
//! `JSStringRef.h`, `JSValueRef.h`, and `JSTypedArray.h` in the macOS SDK.
//! Values are garbage collected; anything held across calls must be
//! protected with [`JSValueProtect`]. Strings created or copied here are
//! released with [`JSStringRelease`].
//!
//! Tested in CI on GitHub's `macos-14` runner only.

use std::os::raw::{c_char, c_double, c_uint, c_void};

#[repr(C)]
pub struct OpaqueJSContext {
    _private: [u8; 0],
}
#[repr(C)]
pub struct OpaqueJSValue {
    _private: [u8; 0],
}
#[repr(C)]
pub struct OpaqueJSString {
    _private: [u8; 0],
}
#[repr(C)]
pub struct OpaqueJSClass {
    _private: [u8; 0],
}
#[repr(C)]
pub struct OpaqueJSPropertyNameAccumulator {
    _private: [u8; 0],
}

pub type JSContextRef = *const OpaqueJSContext;
pub type JSGlobalContextRef = *mut OpaqueJSContext;
pub type JSValueRef = *const OpaqueJSValue;
pub type JSObjectRef = *mut OpaqueJSValue;
pub type JSStringRef = *mut OpaqueJSString;
pub type JSClassRef = *mut OpaqueJSClass;
pub type JSPropertyNameAccumulatorRef = *mut OpaqueJSPropertyNameAccumulator;
pub type JSClassAttributes = c_uint;
pub type JSPropertyAttributes = c_uint;
pub type JSTypedArrayType = c_uint;
pub type JSChar = u16;

pub const kJSPropertyAttributeNone: JSPropertyAttributes = 0;
pub const kJSClassAttributeNone: JSClassAttributes = 0;
pub const kJSTypedArrayTypeUint8Array: JSTypedArrayType = 3;
/// `kJSTypedArrayTypeNone`. macOS (BigInt64 and BigUint64 arrays sit before
/// None) is 11. Android `libjsc.so` from jsc-android 2026004.0.1 (WebKitGTK
/// 2.26) has no BigInt typed arrays, so None is 10. Uint8Array is 3 on both,
/// and that is the type the engine creates and reads.
#[cfg(not(target_os = "android"))]
pub const kJSTypedArrayTypeNone: JSTypedArrayType = 11;
#[cfg(target_os = "android")]
pub const kJSTypedArrayTypeNone: JSTypedArrayType = 10;

pub type JSObjectInitializeCallback = Option<unsafe extern "C" fn(JSContextRef, JSObjectRef)>;
pub type JSObjectFinalizeCallback = Option<unsafe extern "C" fn(JSObjectRef)>;
pub type JSObjectCallAsFunctionCallback = Option<
    unsafe extern "C" fn(
        ctx: JSContextRef,
        function: JSObjectRef,
        this_object: JSObjectRef,
        argument_count: usize,
        arguments: *const JSValueRef,
        exception: *mut JSValueRef,
    ) -> JSValueRef,
>;

/// `JSClassDefinition`. Unused callbacks are `None` / null.
#[repr(C)]
pub struct JSClassDefinition {
    pub version: i32,
    pub attributes: JSClassAttributes,
    pub className: *const c_char,
    pub parentClass: JSClassRef,
    pub staticValues: *const c_void,
    pub staticFunctions: *const c_void,
    pub initialize: JSObjectInitializeCallback,
    pub finalize: JSObjectFinalizeCallback,
    pub hasProperty: *const c_void,
    pub getProperty: *const c_void,
    pub setProperty: *const c_void,
    pub deleteProperty: *const c_void,
    pub getPropertyNames: *const c_void,
    pub callAsFunction: JSObjectCallAsFunctionCallback,
    pub callAsConstructor: *const c_void,
    pub hasInstance: *const c_void,
    pub convertToType: *const c_void,
}

#[cfg_attr(target_os = "macos", link(name = "JavaScriptCore", kind = "framework"))]
#[cfg_attr(target_os = "android", link(name = "jsc", kind = "dylib"))]
unsafe extern "C" {
    // Contexts
    pub fn JSGlobalContextCreate(globalObjectClass: JSClassRef) -> JSGlobalContextRef;
    pub fn JSGlobalContextRelease(ctx: JSGlobalContextRef);
    pub fn JSContextGetGlobalObject(ctx: JSContextRef) -> JSObjectRef;
    pub fn JSEvaluateScript(
        ctx: JSContextRef,
        script: JSStringRef,
        thisObject: JSObjectRef,
        sourceURL: JSStringRef,
        startingLineNumber: i32,
        exception: *mut JSValueRef,
    ) -> JSValueRef;
    pub fn JSGarbageCollect(ctx: JSContextRef);
    pub fn JSContextGetGlobalContext(ctx: JSContextRef) -> JSGlobalContextRef;

    // Strings
    pub fn JSStringCreateWithUTF8CString(string: *const c_char) -> JSStringRef;
    pub fn JSStringRelease(string: JSStringRef);
    pub fn JSStringCreateWithCharacters(chars: *const JSChar, numChars: usize) -> JSStringRef;
    pub fn JSStringGetLength(string: JSStringRef) -> usize;
    pub fn JSStringGetCharactersPtr(string: JSStringRef) -> *const JSChar;
    pub fn JSStringGetMaximumUTF8CStringSize(string: JSStringRef) -> usize;
    pub fn JSStringGetUTF8CString(
        string: JSStringRef,
        buffer: *mut c_char,
        bufferSize: usize,
    ) -> usize;

    // Values
    pub fn JSValueMakeUndefined(ctx: JSContextRef) -> JSValueRef;
    pub fn JSValueMakeNull(ctx: JSContextRef) -> JSValueRef;
    pub fn JSValueMakeBoolean(ctx: JSContextRef, boolean: bool) -> JSValueRef;
    pub fn JSValueMakeNumber(ctx: JSContextRef, number: c_double) -> JSValueRef;
    pub fn JSValueMakeString(ctx: JSContextRef, string: JSStringRef) -> JSValueRef;
    pub fn JSValueMakeFromJSONString(ctx: JSContextRef, string: JSStringRef) -> JSValueRef;
    pub fn JSValueCreateJSONString(
        ctx: JSContextRef,
        value: JSValueRef,
        indent: c_uint,
        exception: *mut JSValueRef,
    ) -> JSStringRef;
    pub fn JSValueIsUndefined(ctx: JSContextRef, value: JSValueRef) -> bool;
    pub fn JSValueIsNull(ctx: JSContextRef, value: JSValueRef) -> bool;
    pub fn JSValueIsBoolean(ctx: JSContextRef, value: JSValueRef) -> bool;
    pub fn JSValueIsNumber(ctx: JSContextRef, value: JSValueRef) -> bool;
    pub fn JSValueIsString(ctx: JSContextRef, value: JSValueRef) -> bool;
    pub fn JSValueIsObject(ctx: JSContextRef, value: JSValueRef) -> bool;
    pub fn JSValueToBoolean(ctx: JSContextRef, value: JSValueRef) -> bool;
    pub fn JSValueToNumber(
        ctx: JSContextRef,
        value: JSValueRef,
        exception: *mut JSValueRef,
    ) -> c_double;
    pub fn JSValueToStringCopy(
        ctx: JSContextRef,
        value: JSValueRef,
        exception: *mut JSValueRef,
    ) -> JSStringRef;
    pub fn JSValueToObject(
        ctx: JSContextRef,
        value: JSValueRef,
        exception: *mut JSValueRef,
    ) -> JSObjectRef;
    pub fn JSValueProtect(ctx: JSContextRef, value: JSValueRef);
    pub fn JSValueUnprotect(ctx: JSContextRef, value: JSValueRef);
    pub fn JSValueGetTypedArrayType(
        ctx: JSContextRef,
        value: JSValueRef,
        exception: *mut JSValueRef,
    ) -> JSTypedArrayType;

    // Objects
    pub fn JSClassCreate(definition: *const JSClassDefinition) -> JSClassRef;
    pub fn JSClassRelease(jsClass: JSClassRef);
    pub fn JSObjectMake(ctx: JSContextRef, jsClass: JSClassRef, data: *mut c_void) -> JSObjectRef;
    pub fn JSObjectGetPrivate(object: JSObjectRef) -> *mut c_void;
    pub fn JSObjectIsFunction(ctx: JSContextRef, object: JSObjectRef) -> bool;
    pub fn JSObjectCallAsFunction(
        ctx: JSContextRef,
        object: JSObjectRef,
        thisObject: JSObjectRef,
        argumentCount: usize,
        arguments: *const JSValueRef,
        exception: *mut JSValueRef,
    ) -> JSValueRef;
    pub fn JSObjectGetProperty(
        ctx: JSContextRef,
        object: JSObjectRef,
        propertyName: JSStringRef,
        exception: *mut JSValueRef,
    ) -> JSValueRef;
    pub fn JSObjectSetProperty(
        ctx: JSContextRef,
        object: JSObjectRef,
        propertyName: JSStringRef,
        value: JSValueRef,
        attributes: JSPropertyAttributes,
        exception: *mut JSValueRef,
    );
    pub fn JSObjectCallAsConstructor(
        ctx: JSContextRef,
        object: JSObjectRef,
        argumentCount: usize,
        arguments: *const JSValueRef,
        exception: *mut JSValueRef,
    ) -> JSObjectRef;
    pub fn JSObjectMakeError(
        ctx: JSContextRef,
        argumentCount: usize,
        arguments: *const JSValueRef,
        exception: *mut JSValueRef,
    ) -> JSObjectRef;

    // Typed arrays (macOS 10.12+)
    pub fn JSObjectMakeTypedArray(
        ctx: JSContextRef,
        arrayType: JSTypedArrayType,
        length: usize,
        exception: *mut JSValueRef,
    ) -> JSObjectRef;
    /// Whether the byte offset is applied has varied across releases; the
    /// engine only reads views whose byte offset is 0.
    pub fn JSObjectGetTypedArrayBytesPtr(
        ctx: JSContextRef,
        object: JSObjectRef,
        exception: *mut JSValueRef,
    ) -> *mut c_void;
    pub fn JSObjectGetTypedArrayByteOffset(
        ctx: JSContextRef,
        object: JSObjectRef,
        exception: *mut JSValueRef,
    ) -> usize;
    pub fn JSObjectGetTypedArrayByteLength(
        ctx: JSContextRef,
        object: JSObjectRef,
        exception: *mut JSValueRef,
    ) -> usize;
}

/// Android `libjsc` exports the execution-time limit. The heap cap does not
/// have an exported setter; see `crate::jsc_heap` in the engine crate.
#[cfg(target_os = "android")]
pub type JSContextGroupRef = *const c_void;

#[cfg(target_os = "android")]
pub type JSShouldTerminateCallback =
    Option<unsafe extern "C" fn(ctx: JSContextRef, context: *mut c_void) -> bool>;

#[cfg(target_os = "android")]
#[link(name = "jsc", kind = "dylib")]
unsafe extern "C" {
    pub fn JSContextGetGroup(ctx: JSContextRef) -> JSContextGroupRef;
    pub fn JSContextGroupSetExecutionTimeLimit(
        group: JSContextGroupRef,
        limit: c_double,
        callback: JSShouldTerminateCallback,
        context: *mut c_void,
    );
}
