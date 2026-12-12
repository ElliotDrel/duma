"""Build a fresh Tauri feed from the final assets of a GitHub draft."""

import base64
import json
import os
import subprocess
from pathlib import Path

repo = os.environ["GH_REPO"]
tag = os.environ["GITHUB_REF_NAME"]
version = tag[1:]
release = json.loads(Path("release.json").read_text())
if not release["draft"] or release["tag_name"] != tag:
    raise SystemExit("Expected a matching draft")
assets = {a["name"]: a["id"] for a in release["assets"]}
if not any(name.endswith(".dmg") for name in assets):
    raise SystemExit("Missing disk image")

config = json.loads(Path("app/src-tauri/tauri.conf.json").read_text())
Path("updater.pub").write_bytes(base64.b64decode(config["plugins"]["updater"]["pubkey"]))


def download(name):
    endpoint = f"repos/{repo}/releases/assets/{assets[name]}"
    return subprocess.check_output(["gh", "api", endpoint, "-H", "Accept: application/octet-stream"])


def entry(suffix):
    name, = [n for n in assets if n.endswith(suffix)]
    signature = download(name + ".sig").decode().strip()
    packet = base64.b64decode(signature, validate=True)
    Path("package.minisig").write_bytes(packet)
    Path("package").write_bytes(download(name))
    subprocess.run(["minisign", "-V", "-q", "-p", "updater.pub", "-m", "package"], check=True)
    fields = packet.decode().splitlines()[2].split("\t")
    if [f for f in fields if f.startswith("version:")] != ["version:" + version]:
        raise SystemExit(f"Missing or mismatched signed version for {name}")
    return {"url": f"https://github.com/{repo}/releases/download/{tag}/{name}", "signature": signature}


mac = entry(".app.tar.gz")
platforms = {"darwin-aarch64": mac, "darwin-x86_64": mac, "windows-x86_64": entry(".exe")}
Path("latest.json").write_text(json.dumps({"version": version, "platforms": platforms}))
