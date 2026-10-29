//! The one safe JavaScriptCore API sugarbun uses.
//!
//! Linux binds the GLib API and macOS binds the system framework's C API.
//! Nothing outside this module knows which backend it is on.
//!
//! A [`Context`] is not `Send`. JavaScriptCore contexts stay on the thread
//! that created them.

use std::marker::PhantomData;

#[cfg(any(target_os = "macos", target_os = "android"))]
mod apple;
#[cfg(any(target_os = "macos", target_os = "android"))]
use apple as backend;

#[cfg(target_os = "linux")]
mod glib;
#[cfg(target_os = "linux")]
use glib as backend;

/// A JavaScript exception that escaped an evaluation or a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsError {
    pub name: String,
    pub message: String,
    pub line: u32,
    pub column: u32,
    pub stack: String,
}

impl std::fmt::Display for JsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.name.is_empty() {
            write!(f, "{}", self.message)
        } else {
            write!(f, "{}: {}", self.name, self.message)
        }
    }
}

impl std::error::Error for JsError {}

/// What a host function throws back into JavaScript.
///
/// The thrown object always has this `name` and `message`. On the GLib
/// backend it is an `Error` instance rather than an instance of the named
/// constructor, so the worker prelude re-types errors from host calls.
#[derive(Debug, Clone)]
pub struct Throw {
    pub name: &'static str,
    pub message: String,
}

impl Throw {
    pub fn type_error(message: impl Into<String>) -> Self {
        Throw {
            name: "TypeError",
            message: message.into(),
        }
    }
    pub fn error(message: impl Into<String>) -> Self {
        Throw {
            name: "Error",
            message: message.into(),
        }
    }
    pub fn named(name: &'static str, message: impl Into<String>) -> Self {
        Throw {
            name,
            message: message.into(),
        }
    }
}

pub type HostResult<'c> = Result<Value<'c>, Throw>;

/// A host function installed with [`Context::function`].
pub type HostFn = Box<dyn for<'c> Fn(&'c Context, &[Value<'c>]) -> HostResult<'c>>;

/// One JavaScriptCore global context.
pub struct Context {
    raw: backend::RawContext,
    _not_send: PhantomData<*mut ()>,
}

/// A JavaScript value tied to the context that made it.
pub struct Value<'c> {
    raw: backend::RawValue,
    ctx: &'c Context,
}

impl Context {
    /// Create a fresh context with only the ECMAScript built-ins.
    pub fn new() -> Result<Self, String> {
        Ok(Context {
            raw: backend::RawContext::new()?,
            _not_send: PhantomData,
        })
    }

    fn wrap(&self, raw: backend::RawValue) -> Value<'_> {
        Value { raw, ctx: self }
    }

    /// Evaluate a classic script. Microtasks drain before this returns.
    pub fn eval(&self, code: &str, source_url: &str) -> Result<Value<'_>, JsError> {
        backend::eval(&self.raw, code, source_url).map(|raw| self.wrap(raw))
    }

    pub fn global(&self) -> Value<'_> {
        self.wrap(backend::global(&self.raw))
    }

    pub fn undefined(&self) -> Value<'_> {
        self.wrap(backend::undefined(&self.raw))
    }

    pub fn null(&self) -> Value<'_> {
        self.wrap(backend::null(&self.raw))
    }

    pub fn boolean(&self, b: bool) -> Value<'_> {
        self.wrap(backend::boolean(&self.raw, b))
    }

    pub fn number(&self, n: f64) -> Value<'_> {
        self.wrap(backend::number(&self.raw, n))
    }

    /// A JavaScript string. Interior NUL bytes are preserved.
    pub fn string(&self, s: &str) -> Value<'_> {
        self.wrap(backend::string(&self.raw, s))
    }

    /// Parse JSON into a JavaScript value.
    pub fn from_json(&self, json: &str) -> Result<Value<'_>, JsError> {
        backend::from_json(&self.raw, json).map(|raw| self.wrap(raw))
    }

    /// A new `Uint8Array` holding a copy of `bytes`.
    pub fn bytes(&self, bytes: &[u8]) -> Result<Value<'_>, JsError> {
        backend::bytes(&self.raw, bytes).map(|raw| self.wrap(raw))
    }

    /// A JavaScript function backed by a Rust closure.
    pub fn function<F>(&self, name: &str, f: F) -> Value<'_>
    where
        F: for<'c> Fn(&'c Context, &[Value<'c>]) -> HostResult<'c> + 'static,
    {
        self.wrap(backend::function(&self.raw, name, Box::new(f)))
    }

    /// Cap script execution on Android, where there is no worker to kill.
    /// `JSContextGroupSetExecutionTimeLimit` is exported by Android `libjsc`.
    /// The callback terminates the script when the limit is reached.
    #[cfg(target_os = "android")]
    pub fn set_execution_time_limit(&self, seconds: f64) {
        backend::set_execution_time_limit(&self.raw, seconds);
    }

    /// Install a host function as a property of `target`.
    pub fn set_function<F>(&self, target: &Value<'_>, name: &str, f: F)
    where
        F: for<'c> Fn(&'c Context, &[Value<'c>]) -> HostResult<'c> + 'static,
    {
        let func = self.function(name, f);
        target.set(name, &func);
    }
}

impl<'c> Value<'c> {
    pub fn context(&self) -> &'c Context {
        self.ctx
    }
    pub fn is_undefined(&self) -> bool {
        backend::is_undefined(&self.raw)
    }
    pub fn is_null(&self) -> bool {
        backend::is_null(&self.raw)
    }
    pub fn is_boolean(&self) -> bool {
        backend::is_boolean(&self.raw)
    }
    pub fn is_number(&self) -> bool {
        backend::is_number(&self.raw)
    }
    pub fn is_string(&self) -> bool {
        backend::is_string(&self.raw)
    }
    pub fn is_object(&self) -> bool {
        backend::is_object(&self.raw)
    }
    pub fn is_function(&self) -> bool {
        backend::is_function(&self.raw)
    }
    pub fn to_bool(&self) -> bool {
        backend::to_bool(&self.raw)
    }
    pub fn to_number(&self) -> f64 {
        backend::to_number(&self.raw)
    }
    /// JavaScript `String(value)`. A value that cannot convert yields "".
    pub fn to_string_lossy(&self) -> String {
        backend::to_string(&self.raw)
    }
    /// `JSON.stringify(value)`, or `None` when it has no JSON form.
    pub fn to_json(&self) -> Option<String> {
        backend::to_json(&self.raw)
    }
    /// Copy of the bytes of a `Uint8Array` whose byte offset is 0.
    pub fn uint8_bytes(&self) -> Option<Vec<u8>> {
        backend::uint8_bytes(&self.raw)
    }
    pub fn get(&self, name: &str) -> Value<'c> {
        self.ctx.wrap(backend::get(&self.raw, name))
    }
    pub fn set(&self, name: &str, value: &Value<'_>) {
        backend::set(&self.raw, name, &value.raw)
    }
    /// Call this value as a function with `this` undefined.
    pub fn call(&self, args: &[Value<'c>]) -> Result<Value<'c>, JsError> {
        let raws: Vec<&backend::RawValue> = args.iter().map(|a| &a.raw).collect();
        backend::call(&self.ctx.raw, &self.raw, &raws).map(|raw| self.ctx.wrap(raw))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eval_arithmetic() {
        let ctx = Context::new().unwrap();
        let v = ctx.eval("1 + 1", "test.js").unwrap();
        assert!(v.is_number());
        assert_eq!(v.to_number(), 2.0);
        assert_eq!(v.to_json().as_deref(), Some("2"));
    }

    #[test]
    fn exception_is_reported() {
        let ctx = Context::new().unwrap();
        let err = ctx
            .eval("\n\nthrow new TypeError('nope')", "x.js")
            .err()
            .unwrap();
        assert_eq!(err.name, "TypeError");
        assert_eq!(err.message, "nope");
        assert_eq!(err.line, 3);
        // The context stays usable after an exception.
        assert_eq!(ctx.eval("40 + 2", "y.js").unwrap().to_number(), 42.0);
    }

    #[test]
    fn syntax_error_is_reported() {
        let ctx = Context::new().unwrap();
        let err = ctx.eval("let = ;", "x.js").err().unwrap();
        assert_eq!(err.name, "SyntaxError");
    }

    #[test]
    fn strings_round_trip() {
        let ctx = Context::new().unwrap();
        let s = ctx.string("héllo \u{1F600} \0 end");
        assert_eq!(s.to_string_lossy(), "héllo \u{1F600} \0 end");
        let g = ctx.global();
        g.set("s", &s);
        assert_eq!(ctx.eval("s.length", "t.js").unwrap().to_number(), 14.0);
    }

    #[test]
    fn json_round_trip() {
        let ctx = Context::new().unwrap();
        let v = ctx.from_json(r#"{"a":[1,2,{"b":null}],"c":"d"}"#).unwrap();
        assert_eq!(v.to_json().unwrap(), r#"{"a":[1,2,{"b":null}],"c":"d"}"#);
        assert!(ctx.from_json("{nope").is_err());
        assert_eq!(ctx.undefined().to_json(), None);
    }

    #[test]
    fn host_function_called_and_throws() {
        let ctx = Context::new().unwrap();
        let g = ctx.global();
        ctx.set_function(&g, "add", |ctx, args| {
            if args.len() != 2 {
                return Err(Throw::type_error("add wants two numbers"));
            }
            Ok(ctx.number(args[0].to_number() + args[1].to_number()))
        });
        assert_eq!(ctx.eval("add(2, 3)", "t.js").unwrap().to_number(), 5.0);
        let err = ctx.eval("add(1)", "t.js").err().unwrap();
        assert_eq!(err.name, "TypeError");
        assert_eq!(err.message, "add wants two numbers");
        let caught = ctx
            .eval(
                "try { add() } catch (e) { e.name === 'TypeError' && e.message }",
                "t.js",
            )
            .unwrap();
        assert_eq!(caught.to_string_lossy(), "add wants two numbers");
    }

    #[test]
    fn call_function_value() {
        let ctx = Context::new().unwrap();
        let f = ctx
            .eval("(function (a, b) { return a * b })", "t.js")
            .unwrap();
        assert!(f.is_function());
        let r = f.call(&[ctx.number(6.0), ctx.number(7.0)]).unwrap();
        assert_eq!(r.to_number(), 42.0);
        let thrower = ctx
            .eval("(() => { throw new RangeError('r') })", "t.js")
            .unwrap();
        assert_eq!(thrower.call(&[]).err().unwrap().name, "RangeError");
    }

    #[test]
    fn bytes_round_trip() {
        let ctx = Context::new().unwrap();
        let b = ctx.bytes(&[1, 2, 3, 255]).unwrap();
        assert_eq!(b.uint8_bytes().unwrap(), vec![1, 2, 3, 255]);
        ctx.global().set("b", &b);
        assert_eq!(
            ctx.eval("b instanceof Uint8Array && b[3]", "t.js")
                .unwrap()
                .to_number(),
            255.0
        );
        let empty = ctx.bytes(&[]).unwrap();
        assert_eq!(empty.uint8_bytes().unwrap(), Vec::<u8>::new());
        assert!(ctx.number(1.0).uint8_bytes().is_none());
    }

    #[test]
    fn microtasks_drain_after_eval() {
        let ctx = Context::new().unwrap();
        ctx.eval(
            "globalThis.r = 0; Promise.resolve(5).then(v => { globalThis.r = v })",
            "t.js",
        )
        .unwrap();
        assert_eq!(ctx.eval("r", "t.js").unwrap().to_number(), 5.0);
    }

    #[test]
    fn panicking_host_function_throws() {
        let ctx = Context::new().unwrap();
        ctx.set_function(&ctx.global(), "boom", |_, _| panic!("kaboom"));
        let err = ctx.eval("boom()", "t.js").err().unwrap();
        assert!(err.message.contains("host function panicked"), "{err:?}");
    }

    #[test]
    fn no_node_or_web_globals() {
        let ctx = Context::new().unwrap();
        let v = ctx
            .eval(
                "[typeof process, typeof require, typeof Buffer, typeof fetch, typeof setTimeout, typeof crypto].join()",
                "t.js",
            )
            .unwrap();
        assert_eq!(
            v.to_string_lossy(),
            "undefined,undefined,undefined,undefined,undefined,undefined"
        );
    }
}
