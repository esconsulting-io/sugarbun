# Artifacts

A `.sugar` file is UTF-8 JSON containing format `1`, producer `sugarbun` version,
`engine_target` (`javascriptcore`), bundled `code`, and `source_map`. A toolkit
adds `toolkit.tools` metadata without changing format 1. It contains source,
not native bytecode. Producer version and engine target are recorded; they do
not themselves reject execution. Unknown format versions are rejected.

The canonical bytes sort object keys and omit insignificant whitespace. Bundle
returns their SHA-256 as a convenience; it is not stored as a trusted signature
and run does not compare it to an external claim. Python `Artifact.bytes` holds
those bytes and `Artifact.write(path)` persists them. The host must authenticate
submitters, verify expected hashes/signatures and protect storage itself.

The `.sugar` extension selects artifact handling. Source extensions select
bundling. Artifacts skip dependency resolution but undergo code compatibility
checks. Tool metadata grants no permissions. A source artifact may move between
Linux and macOS, but language/WebAssembly behavior still depends on each host's
JavaScriptCore version and available APIs. Test the artifact on target hosts.
Before upgrading, run representative stored artifacts with the matching new
CLI/binding; retain the prior version for rollback. See [compatibility](../../CHANGELOG.md).
