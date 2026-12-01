#!/usr/bin/env python3
"""Record external engine evidence separately from registry advisory results."""
import json
import platform
from pathlib import Path
import subprocess


def command(*args):
    try:
        return subprocess.check_output(args, text=True, stderr=subprocess.DEVNULL).strip()
    except (OSError, subprocess.CalledProcessError):
        return None


root = Path(__file__).resolve().parents[1]
result = {
    "platform": platform.platform(),
    "machine": platform.machine(),
    "linux_jsc_pkg_config": command("pkg-config", "--modversion", "javascriptcoregtk-6.0"),
    "linux_jsc_package": command("dpkg-query", "-W", "-f=${binary:Package} ${Version}", "libjavascriptcoregtk-6.0-1"),
    "macos_product_version": command("sw_vers", "-productVersion"),
    "macos_build": command("sw_vers", "-buildVersion"),
    "security_sources": ["https://webkitgtk.org/security/", "https://support.apple.com/en-us/100100"],
    "assessment": "Version inventory only. OSV registry checks do not audit system/Android JavaScriptCore or vendor backports.",
}
android = root / "scripts/android-engine.json"
result["android_provenance"] = json.loads(android.read_text()) if android.exists() else {
    "status": "provenance not recorded; release owner review required",
    "build_script": "scripts/build-android.sh",
}
print(json.dumps(result, indent=2))
