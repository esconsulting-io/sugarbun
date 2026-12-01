#!/usr/bin/env bash
# Fail closed before publication: candidate is the tag commit, on current main,
# and the tag spells the Cargo version exactly. Does not create/change refs.
set -euo pipefail
die() { printf '::error::%s\n' "$*" >&2; exit 1; }
candidate=${1:?candidate SHA required}
tag=${2:?tag required}
version=${3:?version required}
[[ "$candidate" =~ ^[0-9a-f]{40}$ ]] || die "candidate must be a full 40-hex commit SHA"
[[ "$tag" == "v$version" ]] || die "tag $tag does not match Cargo version $version"
[[ "$(git rev-parse HEAD)" == "$candidate" ]] || die "checkout HEAD differs from candidate $candidate"
[[ "$(git rev-parse "refs/tags/$tag^{commit}")" == "$candidate" ]] || die "tag $tag no longer points at candidate $candidate"
git merge-base --is-ancestor "$candidate" refs/remotes/origin/main || die "candidate is not an ancestor of origin/main"
