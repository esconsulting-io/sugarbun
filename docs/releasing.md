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
| `sugarbun-<v>-{aarch64,x86_64}-apple-darwin.tar.gz` | The signed, notarized macOS CLI. Only when the Apple secrets are set |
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

The `macos` job is skipped unless all five secrets below exist. No unsigned macOS binary is ever uploaded. When the secrets exist, the job does the following:

1. Builds `aarch64-apple-darwin` and `x86_64-apple-darwin` on `macos-15`.
2. Signs each binary with the Developer ID Application certificate. It uses the hardened runtime, a secure timestamp, and `scripts/macos-entitlements.plist`, which grants `com.apple.security.cs.allow-jit` for JavaScriptCore's JIT and nothing else.
3. Notarizes each binary with `notarytool`, runs the arm64 binary once, and only then packages both tarballs.

A bare Mach-O cannot be stapled, so Gatekeeper checks the notarization ticket online.

Add these under Settings → Secrets and variables → Actions → Secrets:

| Secret | Value |
| --- | --- |
| `APPLE_CERTIFICATE_P12` | Base64 of the exported "Developer ID Application" certificate and private key: `base64 -i DeveloperID.p12 \| pbcopy` |
| `APPLE_CERTIFICATE_PASSWORD` | The password you set when exporting that `.p12` |
| `APPLE_TEAM_ID` | The 10-character Team ID (developer.apple.com → Membership). The job checks that the certificate belongs to this team |
| `APPLE_ID` | The Apple ID email used for notarization |
| `APPLE_APP_SPECIFIC_PASSWORD` | An app-specific password for that Apple ID (account.apple.com → Sign-In and Security → App-Specific Passwords) |

Getting the certificate: in Xcode → Settings → Accounts → Manage Certificates, add a "Developer ID Application" certificate. This needs the Account Holder role on a paid Apple Developer Program team. Then, in Keychain Access, export the certificate together with its private key as a `.p12`.

The first run after adding the secrets can be a dry run. The signed tarballs appear in the `macos` and `release-assets` workflow artifacts.

macOS wheels are not built yet. They would need the signed CLI copied into `_bin` before `maturin build`.
