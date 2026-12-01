# Security policy

Do not post exploit details, credentials or private artifacts in public issues.
Read the [threat model and platform boundaries](docs/security.md) first.

## Private reporting

The intended route is GitHub's
[private vulnerability report form](https://github.com/esconsulting-io/sugarbun/security/advisories/new).
**Availability is not yet verified for external reporters.** If that route is
unavailable, do not post the vulnerability publicly. Open a non-sensitive issue
asking maintainers to enable private reporting, without reproduction details.
No alternate private email address or response SLA has been established here.
Enabling and testing intake is a release-owner action, not completed by this file.

Include the exact version/commit, platform and `sugarbun info` output, a minimal
reproducer, impact and relevant redacted logs in the private report. Maintainers
can use GitHub's advisory workflow to discuss a fix and coordinate disclosure.

## Versions and updates

SugarBun is prerelease. There is no promised backport or long-term support
window. Test with the latest available revision before reporting, but report
issues affecting older releases too. Upgrade CLI and Python bindings together;
check the C ABI version before linking and test stored artifacts on upgrades.
Linux JavaScriptCore fixes come from distro packages; macOS fixes from OS
updates. A SugarBun upgrade alone does not update those system libraries.

Public-release acceptance includes external private-intake verification and
maintainer ownership of reports. See [release runbook](docs/releasing.md).
