"""Build a fresh Tauri feed from the final assets of a GitHub draft.

Also writes stable-named installer copies, so the README can link to
releases/latest/download/Duma-mac.dmg and Duma-windows-setup.exe.
"""

import base64
import json
import os
import subprocess
from functools import cache
from pathlib import Path

repo = os.environ["GH_REPO"]
tag = os.environ["TAG"]
version = tag[1:]
release = json.loads(Path("release.json").read_text())
if not release["draft"] or release["tag_name"] != tag:
    raise SystemExit("Expected a matching draft")
# Skip the stable-named copies a previous attempt may have uploaded.
STABLE = ("Duma-mac.dmg", "Duma-windows-setup.exe")
assets = {a["name"]: a["id"] for a in release["assets"] if a["name"] not in STABLE}
if not any(name.endswith(".dmg") for name in assets):
    raise SystemExit("Missing disk image")

config = json.loads(Path("app/src-tauri/tauri.conf.json").read_text())
Path("updater.pub").write_bytes(base64.b64decode(config["plugins"]["updater"]["pubkey"]))


@cache
def download(name):
    endpoint = f"repos/{repo}/releases/assets/{assets[name]}"
    return subprocess.check_output(["gh", "api", endpoint, "-H", "Accept: application/octet-stream"])


def entry(suffix):
    name = only(suffix)
    signature = download(name + ".sig").decode().strip()
    packet = base64.b64decode(signature, validate=True)
    Path("package.minisig").write_bytes(packet)
    Path("package").write_bytes(download(name))
    subprocess.run(["minisign", "-V", "-q", "-p", "updater.pub", "-m", "package"], check=True)
    fields = packet.decode().splitlines()[2].split("\t")
    if [f for f in fields if f.startswith("version:")] != ["version:" + version]:
        raise SystemExit(f"Missing or mismatched signed version for {name}")
    return {"url": f"https://github.com/{repo}/releases/download/{tag}/{name}", "signature": signature}


def only(suffix):
    names = [n for n in assets if n.endswith(suffix)]
    if len(names) != 1:
        raise SystemExit(f"Expected one {suffix} asset, found {names}")
    return names[0]


mac = entry(".app.tar.gz")
platforms = {"darwin-aarch64": mac, "darwin-x86_64": mac, "windows-x86_64": entry(".exe")}
Path("latest.json").write_text(json.dumps({"version": version, "platforms": platforms}))
Path("Duma-mac.dmg").write_bytes(download(only(".dmg")))
Path("Duma-windows-setup.exe").write_bytes(download(only("-setup.exe")))
