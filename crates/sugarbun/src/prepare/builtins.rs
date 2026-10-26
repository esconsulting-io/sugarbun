//! The Node built-in module list (layer 1) and the Node globals (layer 2).

/// `require("module").builtinModules` from Node 22, plus the `node:`-only
/// modules. Any `node:` specifier is refused whether or not it is listed.
pub const NODE_BUILTINS: &[&str] = &[
    "_http_agent",
    "_http_client",
    "_http_common",
    "_http_incoming",
    "_http_outgoing",
    "_http_server",
    "_stream_duplex",
    "_stream_passthrough",
    "_stream_readable",
    "_stream_transform",
    "_stream_wrap",
    "_stream_writable",
    "_tls_common",
    "_tls_wrap",
    "assert",
    "assert/strict",
    "async_hooks",
    "buffer",
    "child_process",
    "cluster",
    "console",
    "constants",
    "crypto",
    "dgram",
    "diagnostics_channel",
    "dns",
    "dns/promises",
    "domain",
    "events",
    "fs",
    "fs/promises",
    "http",
    "http2",
    "https",
    "inspector",
    "inspector/promises",
    "module",
    "net",
    "os",
    "path",
    "path/posix",
    "path/win32",
    "perf_hooks",
    "process",
    "punycode",
    "querystring",
    "readline",
    "readline/promises",
    "repl",
    "stream",
    "stream/consumers",
    "stream/promises",
    "stream/web",
    "string_decoder",
    "sys",
    "timers",
    "timers/promises",
    "tls",
    "trace_events",
    "tty",
    "url",
    "util",
    "util/types",
    "v8",
    "vm",
    "wasi",
    "worker_threads",
    "zlib",
    "sea",
    "sqlite",
    "test",
    "test/reporters",
];

/// Node modules sugarbun resolves to a polyfill instead of refusing. Empty
/// in this cut: the `Buffer` polyfill from question 40 is not built yet.
pub const POLYFILLED_MODULES: &[&str] = &[];

/// Unbound references to these fail layer 2 (question 42 policy).
pub const NODE_GLOBALS: &[&str] = &[
    "process",
    "Buffer",
    "require",
    "__dirname",
    "__filename",
    "global",
    "setImmediate",
];

/// The builtin this specifier names, if any.
pub fn node_builtin(specifier: &str) -> Option<&str> {
    if let Some(rest) = specifier.strip_prefix("node:") {
        return Some(rest);
    }
    NODE_BUILTINS.iter().copied().find(|b| *b == specifier)
}

/// Why a specifier is refused outright, before resolution.
pub fn forbidden_specifier(specifier: &str) -> Option<&'static str> {
    let lower = specifier.to_ascii_lowercase();
    if lower.starts_with("http:") || lower.starts_with("https:") || lower.starts_with("//") {
        Some("URL imports are not supported; add the package to package.json and the lockfile")
    } else if lower.starts_with("jsr:") {
        Some("jsr: specifiers are not supported; add the package to package.json and the lockfile")
    } else if lower.starts_with("npm:") {
        Some("npm: specifiers are not supported; add the package to package.json and the lockfile")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins() {
        assert_eq!(node_builtin("fs"), Some("fs"));
        assert_eq!(node_builtin("node:fs"), Some("fs"));
        assert_eq!(node_builtin("fs/promises"), Some("fs/promises"));
        assert_eq!(node_builtin("node:crypto"), Some("crypto"));
        assert_eq!(node_builtin("crypto"), Some("crypto"));
        assert_eq!(node_builtin("node:sqlite"), Some("sqlite"));
        assert_eq!(node_builtin("lodash"), None);
        assert_eq!(node_builtin("./fs"), None);
        assert_eq!(node_builtin("fs-extra"), None);
        assert!(forbidden_specifier("https://esm.sh/x").is_some());
        assert!(forbidden_specifier("npm:lodash").is_some());
        assert!(forbidden_specifier("jsr:@std/path").is_some());
        assert!(forbidden_specifier("lodash").is_none());
    }
}
