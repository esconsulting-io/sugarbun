# Releasing

`.github/workflows/release.yml` builds, tests, and publishes a release. A pushed `v*` tag publishes. Everything else is a dry run.

| Trigger | What it does |
| --- | --- |
| Push a `v*` tag | Build, smoke-test, create the GitHub Release with every asset, then PyPI if `PYPI_PUBLISH` is `true` |
| Actions → release → Run workflow, `dry_run` checked (the default) | Build and smoke-test. Assets are workflow artifacts only. No release, no PyPI |
| Run workflow on a tag ref, `dry_run` unchecked | Same as a tag push, for re-running a release |
| A pull request that touches the release pipeline | Dry run |

A real release fails before it builds anything unless the tag is `v` plus the version in both `Cargo.toml` (`[workspace.package]`) and `bindings/python/pyproject.toml`. Bump both, merge, then tag:

```bash
git tag v0.1.0 && git push origin v0.1.0
```

A version with a `-` (`0.1.0-rc.1`) makes a GitHub prerelease.

## Assets

| File | What it is |
| --- | --- |
| `sugarbun-<v>-cp39-abi3-manylinux_2_39_x86_64.whl` | The wheel, with the CLI inside |
| `sugarbun-<v>-cp39-abi3-manylinux_2_39_aarch64.whl` | Same, arm64 |
| `sugarbun-<v>.tar.gz` | The sdist |
| `sugarbun-<v>-x86_64-unknown-linux-gnu.tar.gz` | The CLI: `sugarbun`, `LICENSE`, `README.md` |
| `sugarbun-<v>-aarch64-unknown-linux-gnu.tar.gz` | Same, arm64 |
| `sugarbun-<v>-{aarch64,x86_64}-apple-darwin.tar.gz` | The macOS CLI (signed and notarized when the macOS signing and App Store Connect API key secrets are set; otherwise unsigned with a warning) |
| `sugarbun-<v>-aarch64-linux-android.tar.gz` | `libsugarbun.so`, `libjsc.so`, `libc++_shared.so`, `include/sugarbun.h`, a small harness. See [android](android.md) |
| `sugarbun-<v>-x86_64-linux-android.tar.gz` | Same, for the emulator and x86_64 devices |
| `<file>.sha256`, `SHA256SUMS` | SHA-256 of every asset, `sha256sum -c` format |

The Linux builds run on Ubuntu 24.04 (`ubicloud-standard-2` and `ubicloud-standard-2-arm`) with the same `libjavascriptcoregtk-6.0-dev` install as CI. They use `scripts/build-wheel.sh`, so the CLI in the tarball and in the wheel is one binary. The Android job runs `scripts/build-android.sh` on `ubicloud-standard-2` and uploads the two `.so` tarballs beside the Linux assets. It does not boot a device; the harness in the tarball is what you run there. A pull request that touches `release.yml` or the Android packaging scripts dry-runs this workflow. The wheel is tagged `manylinux_2_39`, the glibc that the CLI and the extension are built against, and the build fails if either one needs a newer glibc symbol. The wheel does not vendor `libjavascriptcoregtk` (see [Prerequisites](decisions.md#prerequisites)). Strict `auditwheel` would call it `linux_*` because of that library, and PyPI does not take `linux_*` tags.

Before anything is published, every Linux artifact is smoke-tested on a clean Ubuntu 24.04 and a `debian:trixie` container for each architecture. Those machines have only the runtime `libjavascriptcoregtk-6.0-1` and no Rust. The smoke test checks the checksums, then runs `sugarbun --version`, `sugarbun info`, and a hello-world `sugarbun run` from the tarball, with and without a delegated cgroup. It also runs `pip install` on the wheel, then `sugarbun.info()` and `sugarbun.run("hello.ts")`.

The sdist builds, and the workflow builds a wheel from it to prove that. A wheel built from the sdist has no CLI inside. It finds the CLI through `SUGARBUN_CLI` or `PATH`. For that reason the sdist goes on the GitHub Release but not to PyPI, unless `PYPI_INCLUDE_SDIST` is set. With an sdist on PyPI, `pip install sugarbun` on an older glibc, or on macOS before there are macOS wheels, would compile the extension and install a package without its CLI.

## PyPI (one-time setup)

The `pypi` job does nothing until the repository variable `PYPI_PUBLISH` is `true`. It uploads with [Trusted Publishing](https://docs.pypi.org/trusted-publishers/), which uses OIDC and needs no API token.

1. On PyPI, open <https://pypi.org/manage/account/publishing/> and add a pending publisher. If the project already exists, use the project's Settings → Publishing instead.
   - PyPI project name: `sugarbun`
   - Owner: `esconsulting-io`
   - Repository name: `sugarbun`
   - Workflow name: `release.yml`
   - Environment name: `pypi`
2. On GitHub, open Settings → Environments → New environment and create `pypi`. Optional but recommended: add yourself as a required reviewer, and limit deployment tags to `v*`.
3. On GitHub, open Settings → Secrets and variables → Actions → Variables and add these:
   - `PYPI_PUBLISH` = `true`. This turns the PyPI job on.
   - `PYPI_INCLUDE_SDIST` = `true`. Optional. Only set it if you want the sdist on PyPI too (see above).

To test with TestPyPI first, register the same publisher on test.pypi.org and temporarily add `with: repository-url: https://test.pypi.org/legacy/` to the `pypa/gh-action-pypi-publish` step.

## macOS CLI (signing and notarization)

The `macos` job always builds `aarch64-apple-darwin` and `x86_64-apple-darwin` on `macos-15`, smoke-tests the arm64 binary, and packages both tarballs:

1. If `MACOS_CERTIFICATE_P12` is set, it signs each binary with the Developer ID Application certificate (`MACOS_SIGNING_IDENTITY`), hardened runtime, a secure timestamp, and `scripts/macos-entitlements.plist` (which grants `com.apple.security.cs.allow-jit` for JavaScriptCore's JIT and nothing else). If `MACOS_CERTIFICATE_P12` is unset, it emits a warning and uploads unsigned tarballs.
2. If `APPLE_API_KEY_P8`, `APPLE_API_KEY_ID`, and `APPLE_API_ISSUER_ID` are set, it notarizes each signed binary with `xcrun notarytool` using the App Store Connect API key. If those secrets are unset, it emits a warning and skips notarization.

A bare Mach-O cannot be stapled, so Gatekeeper checks the notarization ticket online.

Add these under Settings → Secrets and variables → Actions → Secrets:

| Secret | Value |
| --- | --- |
| `MACOS_CERTIFICATE_P12` | Base64 of the exported "Developer ID Application" certificate and private key: `base64 -i DeveloperID.p12 \| pbcopy` |
| `MACOS_CERTIFICATE_PASSWORD` | The password you set when exporting that `.p12` |
| `MACOS_SIGNING_IDENTITY` | The signing identity name (e.g. `Developer ID Application: ... (TEAMID)`) or SHA-1 hash |
| `APPLE_API_KEY_P8` | Base64 of the App Store Connect API private key `.p8` file: `base64 -i AuthKey_XXXXXXXXXX.p8 \| pbcopy` |
| `APPLE_API_KEY_ID` | The App Store Connect API Key ID |
| `APPLE_API_ISSUER_ID` | The App Store Connect API Issuer ID (UUID) |

Getting the certificate: in Xcode → Settings → Accounts → Manage Certificates, add a "Developer ID Application" certificate. This needs the Account Holder role on a paid Apple Developer Program team. Then, in Keychain Access, export the certificate together with its private key as a `.p12`. Create the App Store Connect API key under App Store Connect → Users and Access → Integrations → App Store Connect API.

The first run after adding the secrets can be a dry run. The signed tarballs appear in the `macos` and `release-assets` workflow artifacts.

macOS wheels are not built yet. They would need the signed CLI copied into `_bin` before `maturin build`.
