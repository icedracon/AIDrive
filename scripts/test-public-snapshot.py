import json
import os
import pathlib
import subprocess
import sys
import tempfile
import unittest
import zipfile


EXPORTER = pathlib.Path(__file__).with_name("prepare-public-snapshot.py").resolve()


class SnapshotTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = pathlib.Path(self.temp.name)
        self.repo = self.root / "repo"
        self.repo.mkdir()
        self.env = {key: value for key, value in os.environ.items() if not key.upper().startswith("GIT_")}
        self.env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
        self.git("init", "-q", "--template=")
        self.git("config", "user.name", "Fixture")
        self.git("config", "user.email", "fixture@example.invalid")
        self.git("config", "core.autocrlf", "false")
        self.git("config", "core.hooksPath", str(self.root / "no-hooks"))

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.repo, env=self.env, stderr=subprocess.PIPE)

    def commit(self):
        self.git("add", ".")
        self.git("-c", "commit.gpgsign=false", "commit", "-qm", "Fixture")

    def run_export(self, *extra):
        return subprocess.run([sys.executable, "-I", "-B", str(EXPORTER), "--revision", "HEAD", "--output", str(self.root / "out"), *extra], cwd=self.repo, env=self.env, capture_output=True)

    def test_export_current_only_and_preserve_original(self):
        (self.repo / "internal.txt").write_text("Historical private fixture")
        self.commit()
        self.git("rm", "internal.txt")
        original = b'D:/Users/' + b'fixture/work D:\\\\Users\\\\' + b'fixture\\\\work /home/' + b'fixture/work'
        (self.repo / "notes.md").write_bytes(original)
        (self.repo / "asset.bin").write_bytes(b"\0binary")
        denied = ["docs/pilot/a", "docs/research/a", "docs/ui-targets/a", "eval/agents/runs/a", "docs/PRODUCT.md", "docs/RELEASE.md"]
        for name in denied:
            target = self.repo / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text("fixture@example.invalid")
        self.commit()
        self.git("update-index", "--chmod=+x", "notes.md")
        self.git("-c", "commit.gpgsign=false", "commit", "-qm", "Executable mode")
        (self.repo / "untracked.txt").write_text("Untracked")
        result = self.run_export()
        self.assertEqual(result.returncode, 0, result.stderr)
        out = self.root / "out"
        self.assertFalse(any((out / name).exists() for name in denied))
        self.assertFalse((out / ".git").exists())
        self.assertFalse((out / "internal.txt").exists())
        self.assertFalse((out / "untracked.txt").exists())
        self.assertNotIn(b"fixture", (out / "notes.md").read_bytes())
        self.assertEqual((self.repo / "notes.md").read_bytes(), original)
        self.assertEqual((out / "asset.bin").read_bytes(), b"\0binary")
        manifest = json.loads((out / "PUBLIC-SNAPSHOT-MANIFEST.json").read_text())
        modes = {row["path"]: row["git_mode"] for row in manifest["files"]}
        self.assertEqual(modes["notes.md"], "100755")
        self.assertEqual(sum(row["transformed"] for row in manifest["files"]), 1)
        self.assertNotEqual(self.run_export().returncode, 0)

    def test_office_parts_checked_before_output_creation(self):
        with zipfile.ZipFile(self.repo / "sample.xlsx", "w", zipfile.ZIP_DEFLATED) as office:
            office.writestr("docProps/core.xml", "fixture@example.invalid")
        self.commit()
        self.refused(b"sample.xlsx")
        self.assertFalse((self.root / "out").exists())

    def test_frozen_change_refused_before_output_created(self):
        path = self.repo / "eval/heldout"
        path.mkdir(parents=True)
        (path / "frozen.json").write_text(json.dumps({"set": "eval/heldout/data.json"}))
        (path / "data.json").write_text('"D:/Users/' + 'fixture/work"')
        self.commit()
        self.assertNotEqual(self.run_export().returncode, 0)
        self.assertFalse((self.root / "out").exists())

    def refused(self, name, *extra):
        result = self.run_export(*extra)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(name, result.stderr)
        self.assertNotIn(b"example.invalid", result.stderr.lower())
        self.assertFalse((self.root / "out").exists())

    def test_history_email_refused_without_printing_it(self):
        (self.repo / "authors.md").write_text("Fixture <Fixture@Example.invalid>")
        self.commit()
        self.refused(b"authors.md")

    def test_named_email_refused(self):
        (self.repo / "contact.md").write_text("other@example.invalid")
        self.commit()
        self.refused(b"contact.md", "--deny-email", "OTHER@example.invalid")


if __name__ == "__main__":
    unittest.main()
