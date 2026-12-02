# Releasing

A release is a reviewed, immutable candidate, not merely a successful compile.
This runbook accompanies the candidate-validation and packaging scripts in the
same revision. Do not tag, upload or publish during a review dry run.

## Versions and compatibility

Update the workspace package version in Cargo.toml, explicit SugarBun versions
in workspace.dependencies, bindings/python/pyproject.toml, Cargo.lock and any
example lockfile references. Keep the pinned dependency graph reproducible.
Cargo/tag versions use `0.1.0-rc.1` / `v0.1.0-rc.1`; Python filenames and metadata
use normalized `0.1.0rc1`. Never construct Python filenames from the tag verbatim.
Run the distribution version checker and inspect the actual built filenames.

Check SUGARBUN_ABI_VERSION/header regeneration when C structs change. Update
CHANGELOG.md with the source revision, feature introductions, migration notes
and known limitations. Upgrade CLI/binding together; test stored format-1
artifacts because producer version alone does not enforce compatibility.

## Build and inspect a candidate

From a clean checkout of the exact candidate, with an activated build venv:

```sh
python -m pip install build maturin twine
scripts/build-wheel.sh
scripts/build-sdist.sh
```

The wheel build is native: Linux uses linux_* tags and an external distro JSC,
not manylinux. Linux wheels go to GitHub releases, not PyPI. Native macOS wheels
use the system JSC and a 15.0 deployment target; both CLI and extension must
agree. Source distributions include the locked workspace and build both the
extension and CLI on installation. `python -m sugarbun` and the console script
exec the packaged CLI. Preserve executable permissions and signal/exit behavior.

Use scripts/check-distributions.py to validate built contents/metadata and
version normalization according to its help. `python -m twine check dist/*`
validates Python descriptions (select Python distributions if dist also contains
CLI archives). No upload is needed to run those checks.

CLI archives retain repository-shaped docs and notices at their root. Wheels
place docs at sugarbun/_distribution/_docs; the CLI also embeds help so it needs
no runtime docs path. Keep linked examples, headers, scripts and image assets
when packaging Markdown, or links become unusable. Test links on extracted
archives, not just the repository. Android public binary assets remain blocked
until the engine provenance/redistribution gate is resolved.

## Required evidence before publication

1. Validate the exact final SHA, including formatting/lint/rustdoc, Rust/C/Python tests, native platform tests, dependency/advisory scans, license notices/SBOM, docs and artifact checks. Do not reuse evidence from an earlier SHA.
2. Install each claimed wheel/sdist/CLI archive on its advertised native platform outside the checkout. Test Python versions in the supported range, both shell entry points, version/info/help, denied grants, offline quickstart, signals and cleanup.
3. Run `python scripts/check-docs.py --cli /absolute/installed/sugarbun --python` with the installed binding and source fixtures. Run the archive link gate with `--docs-root /absolute/extracted/root --links-only`.
4. Verify Linux strict native syscall denials, cgroup and watchdog modes, namespace/LSM-unavailable errors, and the explicit compatibility opt-out. Cross-compiling alone is not native evidence.
5. Verify checksums for every asset, full dependency notices, source/license provenance and SBOM coverage including external JSC. Runtime dependencies must match release notes.
6. Inspect the release workflow's required validation jobs, fork-safe permissions and publish conditions. Publication must depend on exact-SHA gates, protected environments and immutable version handling.

Release notes distinguish unsigned/signed/notarized macOS CLI assets. Signing
secrets are owner configuration, not evidence that an artifact was signed.
Python wheel CLIs may be unsigned even if CLI archives are signed: inspect each
artifact separately. Confirm architecture and OS deployment target on each.

## Owner-only setup and support

Repository administrators must configure branch/ruleset protections, required
checks, protected release/PyPI environments, immutable releases and private
vulnerability reporting. Verify the private form as an external reporter.
Maintainers must confirm package ownership, contributor rights and engine
redistribution obligations. A code PR cannot establish these facts.

PyPI publishing uses an explicitly configured trusted publisher/environment.
Register the actual repository/workflow identity and verify ownership before
enabling publication. Never infer publication from a build or GitHub release.
Use the workflow's default dry run to inspect assets; a real release is a
separate owner decision. Do not reuse or overwrite published version numbers.

For a bad release, stop promotion, document the affected versions, withdraw/yank
where appropriate, preserve evidence and publish a corrected new version.
Coordinate vulnerability disclosure privately. There is no promised prerelease
backport window or response SLA; see [SECURITY.md](../SECURITY.md).
