#!/usr/bin/env bash
# Create a delegated cgroup v2 tree for sugarbun workers, owned by the
# calling user, and optionally run a command from inside it.
#
#   scripts/setup-cgroup.sh                 # create the tree, print the export line
#   scripts/setup-cgroup.sh -- cargo test   # create it, then run the command with
#                                           # SUGARBUN_CGROUP set, from <root>/host
#
# Layout (cgroup v2 forbids processes in a cgroup that hands controllers to
# its children, so the supervisor lives in a sibling of the worker leaves):
#
#   $SUGARBUN_CGROUP_ROOT              memory + cpu enabled for children, owned by $USER
#   $SUGARBUN_CGROUP_ROOT/host         the caller's shell / test runner / service
#   $SUGARBUN_CGROUP_ROOT/run-<pid>-N  one leaf per worker, created by sugarbun
#
# Needs sudo once to create the tree and to move the caller into host/.
set -euo pipefail

ROOT="${SUGARBUN_CGROUP_ROOT:-/sys/fs/cgroup/sugarbun}"
PARENT="$(dirname "$ROOT")"
ME="$(id -u):$(id -g)"

if [[ ! -f /sys/fs/cgroup/cgroup.controllers ]]; then
  echo "setup-cgroup: cgroup v2 is not mounted at /sys/fs/cgroup" >&2
  exit 1
fi

for c in memory cpu; do
  if ! grep -qw "$c" "$PARENT/cgroup.subtree_control"; then
    echo "+$c" | sudo tee "$PARENT/cgroup.subtree_control" >/dev/null
  fi
done

sudo mkdir -p "$ROOT/host"
sudo chown "$ME" "$ROOT" "$ROOT/cgroup.procs" "$ROOT/cgroup.subtree_control" "$ROOT/cgroup.threads" \
  "$ROOT/host" "$ROOT/host/cgroup.procs" "$ROOT/host/cgroup.threads"

if ! grep -qw memory "$ROOT/cgroup.subtree_control" || ! grep -qw cpu "$ROOT/cgroup.subtree_control"; then
  echo "+memory +cpu" > "$ROOT/cgroup.subtree_control"
fi

if [[ "${1:-}" == "--" ]]; then
  shift
  echo $$ | sudo tee "$ROOT/host/cgroup.procs" >/dev/null
  export SUGARBUN_CGROUP="$ROOT"
  exec "$@"
fi

echo "export SUGARBUN_CGROUP=$ROOT"
echo "# and run the supervisor from $ROOT/host, e.g.: scripts/setup-cgroup.sh -- <command>"
