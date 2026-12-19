#!/usr/bin/env bash
# Install distro packages on a disposable GitHub-hosted Ubuntu runner.
#
# The hosted image ships third-party apt sources (packages.microsoft.com and
# others) that no SugarBun job uses. When one of them is down, `apt-get update`
# fails and takes the job with it, as the 403s from packages.microsoft.com did
# on 15 December. Keep only the distribution's own sources, and retry transient
# fetch failures.
set -euo pipefail
[[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_ENVIRONMENT:-}" == github-hosted ]] || {
  echo 'This script edits apt sources; it runs only on disposable GitHub-hosted runners.' >&2
  exit 1
}
(( $# > 0 )) || { echo 'usage: ci-apt-install.sh PACKAGE...' >&2; exit 2; }
sudo=""; [[ "$(id -u)" == 0 ]] || sudo=sudo
shopt -s nullglob
for source in /etc/apt/sources.list.d/*.list /etc/apt/sources.list.d/*.sources; do
  if grep -Eq '^[[:space:]]*(deb|deb-src|URIs:)' "$source" \
    && ! grep -Ev '^[[:space:]]*(#|$)' "$source" | grep -Eo 'https?://[^[:space:]]+' \
      | grep -Evq '^https?://([a-z0-9.-]+\.)?(ubuntu\.com|debian\.org)(/|$)'; then
    continue
  fi
  echo "Dropping third-party apt source $source"
  $sudo rm -f "$source"
done
$sudo apt-get -o Acquire::Retries=5 update
$sudo apt-get -o Acquire::Retries=5 install -y "$@"
