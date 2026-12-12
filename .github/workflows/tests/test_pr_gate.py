"""Exercise the actual CI shell step in a disposable repository with a synthetic PR."""

from pathlib import Path
import os
import shutil
import subprocess
import sys
import tempfile
import textwrap
import unittest

ROOT = Path(__file__).resolve().parents[3]


class GateRegression(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.repo = Path(directory.name)
        self.git("init", "-q")
        self.git("config", "user.name", "Fixture")
        self.git("config", "user.email", "fixture@example.invalid")
        self.git("config", "commit.gpgsign", "false")
        self.git("config", "core.autocrlf", "false")
        (self.repo / "scripts").mkdir()
        for name in ("meta_gate.py", "verify.py"):
            shutil.copy(ROOT / "scripts" / name, self.repo / "scripts" / name)
        self.shell = self.repo / "apps/aether-desk/src/demo.rs"
        self.shell.parent.mkdir(parents=True)
        self.shell.write_text("fn original() {}\n")
        self.base = self.commit("initial fixture")

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.repo, text=True).strip()

    def commit(self, subject):
        self.git("add", ".")
        self.git("commit", "-qm", subject)
        return self.git("rev-parse", "HEAD")

    def run_step(self, subject):
        workflow = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        step = workflow.split("- name: Run trusted PR gates", 1)[1].split("\n      - name:", 1)[0]
        commands = textwrap.dedent(step.split("run: |\n", 1)[1])
        if os.name == "nt":
            commands = commands.replace("python3 -I", '"$FIXTURE_PYTHON" -I')
        head = self.commit(subject)
        self.git("checkout", "-q", "--detach", self.base)
        self.git("merge", "--no-ff", "-qm", "Merge candidate into base", head)
        result = subprocess.run(
            [shutil.which("bash"), "--noprofile", "--norc", "-c", commands],
            env={**os.environ, "FIXTURE_PYTHON": Path(sys.executable).as_posix(),
                 "BASE": self.base, "HEAD": head},
            cwd=self.repo, capture_output=True, text=True,
        )
        return result.returncode, result.stdout + result.stderr

    def test_normal(self):
        self.shell.write_text("fn changed() {}\n")
        code, log = self.run_step("fix: ordinary change")
        self.assertEqual(code, 0, log)
        self.assertIn("PASS [static-guards]", log)

    def test_governance_title_ignores_only_platform_merge(self):
        (self.repo / "scripts/meta_gate.py").write_text("# governance change\n")
        code, log = self.run_step("ci: dedicated change")
        self.assertEqual(code, 0, log)

    def test_invalid_governance_title(self):
        (self.repo / "scripts/meta_gate.py").write_text("# governance change\n")
        code, log = self.run_step("fix: unrelated change")
        self.assertEqual(code, 1, log)
        self.assertIn("without governance commit subject", log)

    def test_candidate_cannot_approve_itself(self):
        (self.repo / "scripts/meta_gate.py").write_text("raise SystemExit(0)\n")
        self.shell.write_text("fn changed() {}\n")
        code, log = self.run_step("ci: mixed change")
        self.assertEqual(code, 1, log)
        self.assertIn("must not be mixed", log)

    def test_architecture_boundary(self):
        self.shell.write_text('fn load() { let _ = "app-config.json"; }\n')
        code, log = self.run_step("fix: direct config access")
        self.assertEqual(code, 1, log)
        self.assertIn("black-box bypass", log)

    def test_static_scan_uses_base_even_for_dedicated_governance_change(self):
        (self.repo / "scripts/verify.py").write_text("def run_static_guards(): pass\n")
        # The static guard covers the whole tree, including unchanged lines.
        self.shell.write_text('fn load() { let _ = "app-config.json"; }\n')
        self.git("add", str(self.shell))
        self.git("commit", "-qm", "existing violation")
        self.base = self.git("rev-parse", "HEAD")
        code, log = self.run_step("ci: change the verifier")
        self.assertEqual(code, 1, log)
        self.assertIn("FAIL [static-guards]", log)


if __name__ == "__main__":
    unittest.main()
