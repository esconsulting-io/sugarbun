#!/usr/bin/env python3
"""Fail closed on OSV matches in every tracked Cargo, uv and npm lockfile.

Python >=3.11, standard library only. Sends public package names/versions to OSV,
never source, credentials or local path names. No vulnerability allowlist.
"""
import argparse
import datetime
import json
from pathlib import Path
import subprocess
import sys
import time
import tomllib
import traceback
import urllib.request

ROOT = Path(__file__).resolve().parents[1]


def inventory(root=ROOT):
    paths = subprocess.check_output(
        ["git", "ls-files", "-z"], cwd=root
    ).decode().split("\0")
    packages = {}
    files = []
    local = []

    def add(ecosystem, name, version, path):
        if not name or not version:
            raise ValueError(f"missing package identity in {path}")
        packages.setdefault((ecosystem, name, version), set()).add(path)

    for path in paths:
        name = Path(path).name
        if name not in {"Cargo.lock", "uv.lock", "package-lock.json"}:
            continue
        files.append(path)
        raw = (root / path).read_text()
        if name == "Cargo.lock":
            for p in tomllib.loads(raw)["package"]:
                source = p.get("source", "")
                if not source:
                    local.append({"file": path, "name": p["name"], "source": "workspace"})
                elif source == "registry+https://github.com/rust-lang/crates.io-index":
                    add("crates.io", p["name"], p["version"], path)
                else:
                    raise ValueError(f"unsupported Cargo source in {path}: {source}")
        elif name == "uv.lock":
            for p in tomllib.loads(raw)["package"]:
                source = p["source"]
                if source.get("registry", "").rstrip("/") == "https://pypi.org/simple":
                    add("PyPI", p["name"], p["version"], path)
                elif any(k in source for k in ("editable", "virtual", "directory")):
                    local.append({"file": path, "name": p["name"], "source": "local"})
                else:
                    raise ValueError(f"unsupported Python source in {path}: {source}")
        else:
            lock = json.loads(raw)
            if lock.get("lockfileVersion") not in (2, 3) or "packages" not in lock:
                raise ValueError(f"unsupported npm lock format in {path}")
            for key, p in lock["packages"].items():
                if not key:
                    continue  # root project, not an installed dependency
                if p.get("link"):
                    local.append({"file": path, "name": key, "source": "workspace link"})
                    continue
                resolved = p.get("resolved", "")
                if not resolved.startswith("https://registry.npmjs.org/"):
                    raise ValueError(f"unsupported npm source in {path}: {resolved}")
                add("npm", p.get("name") or key.rsplit("node_modules/", 1)[-1], p["version"], path)
    if not files or not packages:
        raise ValueError("no tracked lockfiles or registry packages found")
    return [dict(ecosystem=e, name=n, version=v, files=sorted(paths))
            for (e, n, v), paths in sorted(packages.items())], files, local


def query(batch):
    payload = {"queries": [{"package": {"ecosystem": p["ecosystem"], "name": p["name"]},
                            "version": p["version"]} for p in batch]}
    req = urllib.request.Request("https://api.osv.dev/v1/querybatch",
                                 data=json.dumps(payload).encode(),
                                 headers={"Content-Type": "application/json"})
    for attempt in range(3):
        try:
            with urllib.request.urlopen(req, timeout=45) as response:
                results = json.load(response)["results"]
            if len(results) != len(batch):
                raise ValueError("OSV returned incomplete results")
            # This API can paginate large result sets. Never treat those as complete.
            if any(r.get("next_page_token") for r in results):
                raise ValueError("OSV result pagination requires manual triage")
            return results
        except (OSError, ValueError, KeyError):
            if attempt == 2:
                raise
            time.sleep(2 ** attempt)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=Path("dependency-report.json"))
    args = parser.parse_args()
    report = {"checked_at": datetime.datetime.now(datetime.timezone.utc).isoformat(),
              "status": "error", "matches": [], "scope": "tracked registry lock entries; excludes external JavaScriptCore"}
    try:
        packages, files, local = inventory()
        report.update(packages=packages, lockfiles=files, local_packages=local)
        for start in range(0, len(packages), 100):
            batch = packages[start:start + 100]
            for package, result in zip(batch, query(batch), strict=True):
                if result.get("vulns"):
                    report["matches"].append(dict(package, vulns=result["vulns"]))
        report["status"] = "vulnerable" if report["matches"] else "clean"
    except Exception as error:
        report["error"] = str(error)
        report["traceback"] = traceback.format_exc()
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n")
    print(f"Dependency scan: {report['status']}; {len(report['matches'])} matches; report: {args.output}")
    if report.get("error"):
        print(report["error"], file=sys.stderr)
    for match in report["matches"]:
        print(f"{match['ecosystem']} {match['name']} {match['version']}: " +
              ", ".join(v["id"] for v in match["vulns"]))
    return 0 if report["status"] == "clean" else 1


if __name__ == "__main__":
    sys.exit(main())
