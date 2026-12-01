#!/usr/bin/env bash
# Fail closed before publication: candidate is the tag commit, on current main,
# and the tag spells the Cargo version exactly. Does not create/change refs.
set -euo pipefail
candidate=${1:?candidate SHA required}
tag=${2:?tag required}
version=${3:?version required}
[[ "$candidate" =~ ^[0-9a-f]{40}$ ]] || exit 1
[[ "$tag" == "v$version" ]] || exit 1
[[ "$(git rev-parse HEAD)" == "$candidate" ]] || exit 1
[[ "$(git rev-parse "refs/tags/$tag^{commit}")" == "$candidate" ]] || exit 1
git merge-base --is-ancestor "$candidate" refs/remotes/origin/main
