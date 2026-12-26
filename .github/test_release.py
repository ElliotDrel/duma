"""Offline release rehearsal. Every external command is intercepted."""

import base64
import json
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import release

SHA = "a" * 40
OTHER = "b" * 40
ROOT = Path(__file__).resolve().parents[1]


class ReleaseTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.addCleanup(os.chdir, Path.cwd())
        os.chdir(tmp.name)
        self.enterContext(patch.dict(os.environ, {
            "GITHUB_EVENT_NAME": "workflow_dispatch", "GITHUB_REPOSITORY": release.REPO,
            "GITHUB_REF": "refs/heads/main", "GITHUB_RUN_ATTEMPT": "1", "GITHUB_RUN_ID": "123",
            "GITHUB_SHA": SHA, "REVIEWED_SHA": SHA, "HAS_FALLBACK": "false",
            "SUPABASE_DB_PASSWORD": "fake", "SUPABASE_ACCESS_TOKEN": "fake",
        }, clear=True))
        self.enterContext(patch("subprocess.check_output", side_effect=self.fake))
        self.head = self.main = self.tag_sha = SHA
        self.effects = []
        self.tags = []
        self.drafts = []
        self.fail = None
        self.branch = "main"
        self.rules = [{"type": "required_reviewers", "reviewers": [
            {"type": "User", "reviewer": {"login": "ElliotDrel"}}
        ]}]
        self.signing_rules = self.rules.copy()
        self.history = [{"state": "approved", "user": {"login": "ElliotDrel"},
                         "environments": [{"name": "production", "id": 7}]}]
        self.draft = {"id": 5, "draft": True, "tag_name": "v1.2.3", "target_commitish": SHA, "assets": []}
        Path("Cargo.toml").write_text('[workspace.package]\nversion="1.2.3"')
        Path("app/src-tauri").mkdir(parents=True)
        Path("app/package.json").write_text('{"version":"1.2.3"}')
        config = "app/src-tauri/tauri.conf.json"
        Path(config).write_bytes((ROOT / config).read_bytes())
        Path("incoming").mkdir()
        for platform, files in release.FILES.items():
            root = Path("target/universal-apple-darwin" if platform == "mac" else "target")
            for pattern in files.values():
                file = root / "release/bundle" / pattern.replace("*", "Duma")
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_bytes(b"installer")
                if file.suffix != ".dmg":
                    Path(str(file) + ".sig").write_bytes(base64.b64encode(b"a\nb\nc\tversion:1.2.3"))
            release.stage(platform)
            Path("staged").rename(Path("incoming", platform))

    def fake(self, args, **kwargs):
        tool, *args = args
        if tool == "git":
            return self.head
        if tool == "minisign":
            if self.fail == tool:
                raise subprocess.CalledProcessError(1, tool)
            return ""
        if tool == "supabase":
            self.effects.append(args[0])
            if self.fail == args[0]:
                raise subprocess.CalledProcessError(1, tool)
            return ""
        self.assertEqual((tool, args[0]), ("gh", "api"))
        endpoint = args[1].removeprefix("repos/ElliotDrel/duma/")
        if endpoint.startswith("https://uploads.github.com/repos/ElliotDrel/duma/releases/5/assets?name="):
            file = Path(args[-1])
            digest = "sha256:changed" if self.fail == "upload" else release.digest(file)
            self.draft["assets"].append({"name": file.name, "digest": digest})
            return "{}"
        if endpoint == "git/refs":
            self.assertIn("sha=" + SHA, args)
            self.effects.append("tag")
            self.tags.append({"name": "v1.2.3"})
            return "{}"
        if endpoint == "releases" and "draft=true" in args:
            self.assertIn("target_commitish=" + SHA, args)
            self.effects.append("draft")
            self.drafts.append(self.draft)
            return json.dumps(self.draft)
        if "PATCH" in args:
            self.assertEqual(endpoint, "releases/5")
            self.effects.append("publish")
            return "{}"
        return json.dumps({
            "git/ref/heads/main": {"object": {"sha": self.main}},
            "environments/signing/deployment-branch-policies": {
                "total_count": 1, "branch_policies": [{"name": self.branch}]
            },
            "environments/signing": {"id": 6, "name": "signing", "protection_rules": self.signing_rules,
                                     "deployment_branch_policy": {"custom_branch_policies": True}},
            "environments/production/deployment-branch-policies": {
                "total_count": 1, "branch_policies": [{"name": self.branch}]
            },
            "environments/production": {"id": 7, "name": "production", "protection_rules": self.rules,
                                        "deployment_branch_policy": {"custom_branch_policies": True}},
            "actions/runs/123/approvals": self.history,
            "tags": [[], self.tags], "releases": [[], self.drafts],
            "releases/5": self.draft, "git/ref/tags/v1.2.3": {"object": {"sha": self.tag_sha}},
        }[endpoint])

    def blocked(self):
        with self.assertRaises(SystemExit):
            release.publish()
        self.assertEqual(self.effects, [])

    def test_workflow(self):
        workflow = (ROOT / ".github/workflows/release.yml").read_text()
        self.assertEqual(workflow.split("on:\n", 1)[1].split("\n\n")[0].splitlines()[0], "  workflow_dispatch:")
        self.assertNotIn("  push:", workflow)
        self.assertNotIn("dry-run", workflow)
        self.assertIn("  group: release\n  queue: max", workflow)
        for path in ("workflows/release.yml", "workflows/ci.yml", "actions/setup/action.yml"):
            for action in re.findall(r"uses: (\S+)", (ROOT / ".github" / path).read_text()):
                if not action.startswith("./"):
                    self.assertRegex(action, r"@[a-f0-9]{40}$")
        before, production = workflow.split("\n  production:")
        self.assertNotIn("contents: write", before)
        self.assertNotIn("supabase ", before)
        self.assertIn("environment: signing", before)
        self.assertIn("needs: [preflight, test, build]", production)
        self.assertIn("name: production", production)
        self.assertEqual(production.count("actions/download-artifact@"), 2)

    def test_success(self):
        # GitHub can report a branch name for an already-created tag.
        self.draft["target_commitish"] = "main"
        release.publish()
        self.assertEqual(self.effects, ["tag", "draft", "link", "db", "functions", "publish"])
        self.assertEqual(len(self.draft["assets"]), 6)

    def test_failed_migration(self):
        self.fail = "db"
        with self.assertRaises(subprocess.CalledProcessError):
            release.publish()
        self.assertEqual(self.effects, ["tag", "draft", "link", "db"])

    def test_rejected_contexts(self):
        for key, value in [
            ("GITHUB_EVENT_NAME", "push"), ("GITHUB_REF", "refs/tags/v1.2.3"),
            ("GITHUB_RUN_ATTEMPT", "2"), ("REVIEWED_SHA", OTHER),
            ("SUPABASE_DB_PASSWORD", ""), ("SUPABASE_ACCESS_TOKEN", ""),
        ]:
            with self.subTest(key=key), patch.dict(os.environ, {key: value}):
                with patch.object(release, "prepare", return_value={}):
                    self.blocked()

    def test_main_advanced(self):
        self.main = OTHER
        self.blocked()

    def test_wrong_checkout(self):
        self.head = OTHER
        self.blocked()

    def test_no_rules(self):
        self.rules.clear()
        self.blocked()

    def test_wildcard_policy(self):
        self.branch = "*"
        self.blocked()

    def test_preflight_checks_both_environments_and_version_before_building(self):
        release.preflight()
        self.signing_rules.clear()
        with self.assertRaisesRegex(SystemExit, "protected signing"):
            release.preflight()
        self.signing_rules = self.rules.copy()
        self.rules.clear()
        with self.assertRaisesRegex(SystemExit, "protected production"):
            release.preflight()
        self.rules = self.signing_rules.copy()
        self.tags.append({"name": "v1.2.3"})
        with self.assertRaisesRegex(SystemExit, "Version already used"):
            release.preflight()
        self.assertEqual(self.effects, [])

    def test_upload_digest_mismatch_aborts_before_deployment(self):
        self.fail = "upload"
        with self.assertRaisesRegex(SystemExit, "uploaded bytes changed"):
            release.publish()
        self.assertEqual(self.effects, ["tag", "draft"])

    def test_secret_fallback(self):
        os.environ["HAS_FALLBACK"] = "true"
        with self.assertRaisesRegex(SystemExit, "Move release secrets"):
            release.preflight()
        self.assertEqual(self.effects, [])

    def test_wrong_signed_version(self):
        folder = Path("incoming/mac")
        (folder / "Duma.app.tar.gz.sig").write_bytes(base64.b64encode(b"a\nb\nc\tversion:1.2.2"))
        (folder / "manifest.json").write_text(json.dumps(release.manifest(folder, "mac")))
        self.blocked()

    def test_no_approval(self):
        self.history.clear()
        self.blocked()

    def test_wrong_reviewer(self):
        self.history[0]["user"]["login"] = "someone"
        self.blocked()

    def test_recreated_environment(self):
        self.history[0]["environments"][0]["id"] = 99
        self.blocked()

    def test_existing_draft(self):
        self.drafts.append(dict(self.draft, target_commitish=OTHER))
        self.blocked()

    def test_downgrade(self):
        self.tags.append({"name": "v1.10.0"})
        self.blocked()

    def test_missing_installer(self):
        Path("incoming/windows/Duma-windows-setup.exe").unlink()
        self.blocked()

    def test_changed_dmg(self):
        Path("incoming/mac/Duma-mac.dmg").write_bytes(b"changed")
        self.blocked()

    def test_mixed_runs(self):
        path = Path("incoming/mac/manifest.json")
        path.write_text(json.dumps(dict(json.loads(path.read_bytes()), run="124")))
        self.blocked()

    def test_invalid_signature(self):
        self.fail = "minisign"
        with self.assertRaises(subprocess.CalledProcessError) as error:
            release.publish()
        self.assertEqual(error.exception.cmd, "minisign")
        self.assertEqual(self.effects, [])

    def test_moved_tag(self):
        self.tag_sha = OTHER
        with self.assertRaises(SystemExit):
            release.publish()
        self.assertEqual(self.effects, ["tag", "draft"])


if __name__ == "__main__":
    unittest.main()
