#!/usr/bin/env python3
"""Collect read-only repository controls. Missing permissions are NOT a pass.

The JSON may contain private organization policy details: keep it in the review
record, not in a public release. Requires gh authentication; makes GETs only.
"""
import argparse
import datetime
import json
import subprocess
from urllib.parse import quote


def read(endpoint):
    result = subprocess.run(
        ["gh", "api", "--method", "GET", endpoint], capture_output=True, text=True
    )
    if result.returncode:
        return {"status": "unverified", "error": result.stderr.strip()}
    try:
        return {"status": "observed", "data": json.loads(result.stdout)}
    except json.JSONDecodeError:
        return {"status": "unverified", "error": "Response was not JSON"}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", default="esconsulting-io/sugarbun")
    parser.add_argument("--output", required=True)
    args = parser.parse_args()
    root = f"repos/{args.repo}"
    repository = read(root)
    branch = repository.get("data", {}).get("default_branch", "main")
    endpoints = {
        "repository": root,
        "rulesets_including_parents": f"{root}/rulesets?includes_parents=true&per_page=100",
        "main_protection": f"{root}/branches/{quote(branch, safe='')}/protection",
        "private_vulnerability_reporting": f"{root}/private-vulnerability-reporting",
        "actions_permissions": f"{root}/actions/permissions",
        "workflow_permissions": f"{root}/actions/permissions/workflow",
        "fork_approval_policy": f"{root}/actions/permissions/fork-pr-contributor-approval",
        "release_environment": f"{root}/environments/release",
        "pypi_environment": f"{root}/environments/pypi",
        "ocr_environment": f"{root}/environments/ocr",
        "release_immutability": f"{root}/immutable-releases",
    }
    result = {
        "observed_at": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "repository": args.repo,
        "interpretation": "GET evidence only. 403/404/unavailable means unverified, not disabled. Empty repository rulesets alone do not establish all protection. Admin and outside-account rehearsals remain required.",
        "checks": {name: {"endpoint": endpoint, **(repository if name == "repository" else read(endpoint))}
                   for name, endpoint in endpoints.items()},
    }
    with open(args.output, "w") as target:
        json.dump(result, target, indent=2)
        target.write("\n")
    for name, check in result["checks"].items():
        print(f"{name}: {check['status']}")
    # Collection succeeds even on a limited account, but cannot certify launch.
    print("Collection complete; this is not an approval or a protection audit pass.")


if __name__ == "__main__":
    main()
