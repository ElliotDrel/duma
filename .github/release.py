"""Release only the reviewed main commit. Run from the repository root."""

import base64
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tomllib
from pathlib import Path

REPO = "ElliotDrel/duma"
OWNER = "ElliotDrel"
PROJECT = "lppvkjxiuixbljckwyfg"
FILES = {
    "mac": {"Duma-mac.dmg": "dmg/*.dmg", "Duma.app.tar.gz": "macos/*.app.tar.gz"},
    "windows": {"Duma-windows-setup.exe": "nsis/*-setup.exe"},
}
env = os.environ


def require(ok, message):
    if not ok:
        raise SystemExit(message)


def run(*args):
    # Keep backend credentials out of git, gh and signature verification.
    child = env.copy()
    if args[0] == "supabase":
        child.pop("GH_TOKEN", None)
    else:
        child.pop("SUPABASE_ACCESS_TOKEN", None)
        child.pop("SUPABASE_DB_PASSWORD", None)
    return subprocess.check_output(args, env=child, text=True).strip()


def api(path, *args):
    return json.loads(run("gh", "api", f"repos/{REPO}/{path}", *args))


def check_head():
    sha = env["GITHUB_SHA"]
    require(
        env["GITHUB_EVENT_NAME"] == "workflow_dispatch"
        and env["GITHUB_REPOSITORY"] == REPO
        and env["GITHUB_REF"] == "refs/heads/main"
        and env["GITHUB_RUN_ATTEMPT"] == "1"
        and re.fullmatch("[0-9a-f]{40}", sha)
        and sha == env["REVIEWED_SHA"] == run("git", "rev-parse", "HEAD")
        and api("git/ref/heads/main")["object"]["sha"] == sha,
        "Dispatch a fresh run at the reviewed main HEAD",
    )


def protection(name):
    details = api(f"environments/{name}")
    policies = api(f"environments/{name}/deployment-branch-policies")
    rules = [r for r in details["protection_rules"] if r["type"] == "required_reviewers"]
    require(
        details["name"] == name
        and (details["deployment_branch_policy"] or {}).get("custom_branch_policies") is True
        and policies["total_count"] == 1
        and [p["name"] for p in policies["branch_policies"]] == ["main"]
        and len(rules) == 1
        and len(rules[0]["reviewers"]) == 1
        and rules[0]["reviewers"][0]["type"] == "User"
        and rules[0]["reviewers"][0]["reviewer"]["login"] == OWNER,
        f"Require protected {name} with Elliot as sole reviewer",
    )
    return details["id"]


def preflight():
    require(env["HAS_FALLBACK"] == "false", "Move release secrets into environments")
    check_head()
    protection("signing")
    protection("production")
    check_versions("v" + version())


def approval(name):
    check_head()
    expected = protection(name)
    history = api(f"actions/runs/{env['GITHUB_RUN_ID']}/approvals")
    require(any(
        review["state"] == "approved" and review["user"]["login"] == OWNER
        and any(e["id"] == expected and e["name"] == name for e in review["environments"])
        for review in history
    ), f"Missing Elliot's {name} approval for this run")


def number(version):
    part = r"(?:0|[1-9][0-9]*)"
    require(re.fullmatch(fr"{part}\.{part}\.{part}", version), "Expected stable X.Y.Z")
    return tuple(map(int, version.split(".")))


def version():
    value = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    number(value)
    require(value == json.loads(Path("app/package.json").read_bytes())["version"], "Version mismatch")
    return value


def digest(path):
    require(path.is_file() and path.stat().st_size, f"Missing or empty {path}")
    with path.open("rb") as stream:
        return "sha256:" + hashlib.file_digest(stream, "sha256").hexdigest()


def manifest(folder, platform):
    names = set(FILES[platform])
    names.update(n + ".sig" for n in FILES[platform] if not n.endswith(".dmg"))
    return {
        "platform": platform, "sha": env["GITHUB_SHA"], "run": env["GITHUB_RUN_ID"],
        "version": version(), "files": {n: digest(folder / n) for n in names},
    }


def stage(platform):
    root = Path("target/universal-apple-darwin" if platform == "mac" else "target")
    folder = Path("staged")
    folder.mkdir()
    for name, pattern in FILES[platform].items():
        source, = (root / "release/bundle").glob(pattern)
        shutil.copyfile(source, folder / name)
        if not name.endswith(".dmg"):
            shutil.copyfile(str(source) + ".sig", folder / (name + ".sig"))
    (folder / "manifest.json").write_text(json.dumps(manifest(folder, platform)))


def prepare(tag):
    out = Path("outgoing")
    out.mkdir()
    for platform in FILES:
        folder = Path("incoming", platform)
        expected = manifest(folder, platform)
        require(json.loads((folder / "manifest.json").read_bytes()) == expected, "Mixed artifacts")
        for name in expected["files"]:
            shutil.copyfile(folder / name, out / name)

    config = json.loads(Path("app/src-tauri/tauri.conf.json").read_bytes())
    Path("updater.pub").write_bytes(base64.b64decode(config["plugins"]["updater"]["pubkey"]))

    def entry(name):
        signature = (out / (name + ".sig")).read_text().strip()
        packet = base64.b64decode(signature, validate=True)
        Path("package.minisig").write_bytes(packet)
        run("minisign", "-V", "-q", "-p", "updater.pub", "-m", str(out / name), "-x", "package.minisig")
        fields = packet.decode().splitlines()[2].split("\t")
        require([f for f in fields if f.startswith("version:")] == ["version:" + tag[1:]],
                f"Missing or mismatched signed version for {name}")
        return {"url": f"https://github.com/{REPO}/releases/download/{tag}/{name}", "signature": signature}

    mac = entry("Duma.app.tar.gz")
    platforms = {"darwin-aarch64": mac, "darwin-x86_64": mac, "windows-x86_64": entry("Duma-windows-setup.exe")}
    (out / "latest.json").write_text(json.dumps({"version": tag[1:], "platforms": platforms}))
    return {p.name: digest(p) for p in out.iterdir()}


def check_versions(tag, draft_id=None):
    for path, key in (("tags", "name"), ("releases", "tag_name")):
        for page in api(path, "--paginate", "--slurp"):
            for item in page:
                existing = item[key]
                if draft_id and existing == tag:
                    if path == "releases":
                        require(item["id"] == draft_id, "Unexpected draft")
                    continue
                if path == "releases" or re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", existing):
                    require(existing.startswith("v") and number(existing[1:]) < number(tag[1:]),
                            f"Version already used or superseded by {existing}")


def publish():
    sha = env["GITHUB_SHA"]
    require(env.get("SUPABASE_ACCESS_TOKEN") and env.get("SUPABASE_DB_PASSWORD"), "Missing backend secrets")
    tag = "v" + version()
    assets = prepare(tag)
    check_versions(tag)
    approval("production")
    api("git/refs", "-f", f"ref=refs/tags/{tag}", "-f", f"sha={sha}")
    draft = api("releases", "-f", f"tag_name={tag}", "-f", f"target_commitish={sha}",
                "-f", f"name=Duma {tag}", "-F", "draft=true", "-F", "generate_release_notes=true")
    release_id = draft["id"]

    def verify():
        check_versions(tag, release_id)
        current = api(f"releases/{release_id}")
        require(
            current["draft"] is True and current["tag_name"] == tag
            and current["target_commitish"] == sha
            and api(f"git/ref/tags/{tag}")["object"]["sha"] == sha
            and len(current["assets"]) == len(assets)
            and {a["name"]: a["digest"] for a in current["assets"]} == assets,
            "Draft, tag or uploaded bytes changed",
        )
        check_head()

    for name in assets:
        url = f"https://uploads.github.com/repos/{REPO}/releases/{release_id}/assets?name={name}"
        run("gh", "api", url, "-H", "Content-Type: application/octet-stream", "--input", f"outgoing/{name}")
    verify()
    run("supabase", "link", "--project-ref", PROJECT)
    run("supabase", "db", "push", "--remote", "--skip-vault", "--yes")
    run("supabase", "functions", "deploy", "token", "polish", "--use-api", "--yes")
    verify()
    api(f"releases/{release_id}", "-X", "PATCH", "-F", "draft=false", "-f", "make_latest=true")


if __name__ == "__main__":
    match sys.argv[1:]:
        case ["preflight"]:
            preflight()
        case ["signing" | "production" as name]:
            approval(name)
        case ["stage", platform]:
            stage(platform)
        case ["publish"]:
            publish()
        case _:
            raise SystemExit("Unexpected command")
