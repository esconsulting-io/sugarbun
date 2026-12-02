# Distribution license provenance

The root project remains MIT. `scripts/distribution.py` copies the complete
license, notice and copyright files from the exact Cargo registry packages
selected by `cargo tree --locked --target TARGET --edges normal,build`.
The inventory is a conservative build closure, not a count of linked runtime
components. Python wheels inventory both the copied CLI and Python extension.
The embedded web-streams-polyfill has its own MIT text and component checksum.
JavaScriptCore is an external OS-managed component on desktop platforms.

Some published crates omit their license files. `upstream-index.json` maps their
exact name/version to checked-in upstream texts, immutable source URLs, and
SHA-256 hashes. The packaging script verifies those hashes. Where the crate's
recorded source revision is unavailable or contains no license file, the index
records a distinct `license_revision`; these are upstream license supplements,
not proof that the downloaded crate was built from that later revision.
`async-scoped`, `typedmap`, and `cms` declare an Apache-2.0/MIT choice in their source metadata but ship
neither text; the supplement preserves the standard Apache-2.0 text for that
alternative. No copyright owner or contribution approval has been invented.

Before publication the owner must review the differing revisions and confirm
contribution/redistribution rights. The manifest makes this remaining review
explicit rather than silently presenting inferred provenance as verified.
When dependencies change, packaging fails if a selected crate lacks texts;
add a reviewed supplement for that exact version, with source URL and hash.
Do not reuse a version-specific supplement automatically for a new version.

Android binaries have separate unresolved provenance and licensing. See
`scripts/android-engine.json`; internal research archives are excluded from
public release promotion. Desktop license coverage does not clear Android.

Nono is pinned to 0.82.0 with the optional system-keyring feature disabled. Its
normal/build dependency closure still includes Sigstore verification and Typify
schema-generation crates. Nono, Sigstore 0.15.1 and Typify 0.8.0 omit license
texts from their published crates; supplements preserve the Apache-2.0 files
from each crate's recorded source commit. CMS 0.2.3 declares Apache-2.0 OR MIT
but omits both texts, so the index records selection of the Apache-2.0 alternative.
The root project remains MIT; third-party notices, full texts and SBOM entries
must accompany distributions. Dependency upgrades must revalidate this coverage.
