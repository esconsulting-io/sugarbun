#!/usr/bin/env bash
# On disposable GitHub-hosted Ubuntu runners, allow only this job's SugarBun
# executables to create user namespaces. Never relax a host-wide sysctl.
set -euo pipefail
[[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_ENVIRONMENT:-}" == github-hosted ]] || {
  echo 'This preparation is restricted to disposable GitHub-hosted CI runners.' >&2
  exit 1
}
: "${GITHUB_WORKSPACE:?}" "${RUNNER_TEMP:?}" "${GITHUB_ENV:?}"
# Keep all transient installed/build executables within this job's root.
echo "TMPDIR=$RUNNER_TEMP" >> "$GITHUB_ENV"
[[ "$(uname -s)" == Linux ]] || exit 0
# Debian containers have no AppArmor parser/policy namespace to administer.
# Their Docker profile is configured by the job, not altered from within it.
[[ -f /.dockerenv ]] && exit 0
if [[ ! -e /proc/sys/kernel/apparmor_restrict_unprivileged_userns ]]; then
  exit 0
fi
for root in "$GITHUB_WORKSPACE" "$RUNNER_TEMP"; do
  # Reject policy syntax rather than interpolating an uncontrolled attachment.
  [[ "$root" =~ ^/[a-zA-Z0-9_./-]+$ && "$root" != / ]] || exit 1
done
command -v apparmor_parser >/dev/null || { echo 'AppArmor parser required' >&2; exit 1; }
policy="$RUNNER_TEMP/sugarbun-ci.apparmor"
cat > "$policy" <<POLICY
abi <abi/4.0>,
include <tunables/global>
profile sugarbun-ci-workspace "$GITHUB_WORKSPACE/**/sugarbun" flags=(unconfined) {
  userns,
}
profile sugarbun-ci-installed "$RUNNER_TEMP/**/sugarbun" flags=(unconfined) {
  userns,
}
profile sugarbun-ci-native "$GITHUB_WORKSPACE/target/**/native_confinement*" flags=(unconfined) {
  userns,
}
profile sugarbun-ci-container flags=(unconfined) {
  userns,
}
POLICY
sudo apparmor_parser -r "$policy"
echo 'Scoped userns profiles loaded; strict native tests must still prove the kernel boundary.'
