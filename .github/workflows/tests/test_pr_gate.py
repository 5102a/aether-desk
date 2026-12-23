"""Exercise the actual CI shell step in a disposable repository with a synthetic PR."""

from pathlib import Path
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import textwrap
import unittest
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[3]

# Job blocks must not opt out of checkout credentials when they push. Match
# unquoted, single-quoted and double-quoted YAML spellings with flexible spacing.
PERSIST_CREDENTIALS_FALSE_RE = re.compile(
    r"""(?mi)^[ \t]*persist-credentials[ \t]*:[ \t]*(?:"false"|'false'|false)[ \t]*(?:#[^\n]*)?$"""
)

# dtolnay/rust-toolchain commit SHA -> toolchain version baked into that commit's action.yml
# (`env: toolchain: <version>` in its "Parse toolchain version" step). Re-verify against
# https://raw.githubusercontent.com/dtolnay/rust-toolchain/<sha>/action.yml when changing a pin.
DTOLNAY_PINNED_TOOLCHAINS = {
    "be52e43a62bf64eb2a436df752ae83cd2f34e88b": "1.100.1",
}


class NpmPublisherRegression(unittest.TestCase):
    def test_trusted_workflow(self):
        workflows = ROOT / ".github/workflows"
        auto = (workflows / "auto-release.yml").read_text(encoding="utf-8")
        sdk = (workflows / "sdk-release.yml").read_text(encoding="utf-8")
        self.assertNotIn("npm publish ", sdk)
        self.assertNotIn("publish_npm:", sdk + auto)
        self.assertIn("npm pack", sdk)
        self.assertNotIn("pull_request", auto)
        job = auto.split("  publish-npm-direct:", 1)[1].split("\n  publish-sdk:", 1)[0]
        self.assertIn("github.ref == 'refs/heads/main'", job)
        self.assertIn("vars.ENABLE_NPM_PUBLISH == 'true'", job)
        self.assertIn("id-token: write", job)
        self.assertIn("--provenance", job)
        self.assertNotIn("secrets.NPM_TOKEN", job.split("Publish verified SDK", 1)[0])

    def test_auth_and_tag_selection(self):
        auto = (ROOT / ".github/workflows/auto-release.yml").read_text(encoding="utf-8")
        step = auto.split("Publish verified SDK to npm", 1)[1].split("\n  publish-sdk:", 1)[0]
        script = textwrap.dedent(step.split("run: |\n", 1)[1])
        # Execute the real release step with a shell function that never contacts npm.
        stub = """
        npm() {
            echo "auth=${NODE_AUTH_TOKEN:-oidc} config=${NPM_CONFIG_USERCONFIG:-none} $*"
            return "$FAIL"
        }
        """
        cases = [
            ("true", "unused", "false", 0, "auth=oidc config=none publish ./sdk.tgz", "latest"),
            ("false", "fixture", "true", 0, "auth=fixture config=config publish ./sdk.tgz", "canary"),
            ("true", "unused", "false", 1, "Allow npm publish", "latest"),
            ("false", "", "false", 1, "without authentication", None),
        ]
        for oidc, token, pre, failure, message, tag in cases:
            with self.subTest(oidc=oidc, pre=pre, failure=failure):
                env = dict(os.environ, NODE_AUTH_TOKEN=token, NPM_CONFIG_USERCONFIG="config",
                           NPM_TRUSTED_PUBLISHING=oidc, IS_PRERELEASE=pre, PACKED="sdk.tgz",
                           NPM_VERSION="1.0.0", GITHUB_REPOSITORY="owner/repo",
                           GITHUB_STEP_SUMMARY="/dev/null", FAIL=str(failure))
                result = subprocess.run([shutil.which("bash"), "--noprofile", "--norc", "-c", stub + script], env=env,
                                        text=True, capture_output=True, timeout=10)
                self.assertEqual(result.returncode, failure, result.stderr)
                self.assertIn(message, result.stdout)
                self.assertNotIn("unused", result.stdout)
                self.assertEqual(result.stdout.count("auth="), int(tag is not None))
                if tag:
                    self.assertIn(f"--tag {tag}", result.stdout)


class AndroidPackageRegression(unittest.TestCase):
    def check_package(self, workflow, apk_ffi, *, sdk=False, aar_ffi=None, omit_aar=False):
        text = (ROOT / ".github/workflows" / workflow).read_text(encoding="utf-8")
        step = text.split("- name: Verify 16 KB ELF alignment", 1)[1].split("\n      - name:", 1)[0]
        # Exercise the actual archive checks without the NDK, signing or staging.
        commands, marker, _ = step.split("run: |\n", 1)[1].partition("\n          for so in ")
        self.assertTrue(marker)
        variant = "debug" if workflow == "ci.yml" else "release"
        with tempfile.TemporaryDirectory() as tmp:
            android = Path(tmp) / "apps/android"
            apk = (
                android / f"app/build/outputs/apk/{variant}/app-{variant}.apk"
                if workflow == "ci.yml"
                else Path(tmp) / f"apps/mobile-rn/android/app/build/outputs/apk/{variant}/app-{variant}.apk"
            )
            apk.parent.mkdir(parents=True)
            with ZipFile(apk, "w") as package:
                package.writestr("lib/arm64-v8a/libjnidispatch.so", b"JNA")
                if apk_ffi is not None:
                    package.writestr("lib/arm64-v8a/libaether_mobile_ffi.so", apk_ffi)
            if sdk:
                module = android / "aether-client-sdk"
                module.mkdir(parents=True, exist_ok=True)
                if not omit_aar:
                    aar = module / f"build/outputs/aar/aether-client-sdk-{variant}.aar"
                    aar.parent.mkdir(parents=True)
                    with ZipFile(aar, "w") as package:
                        package.writestr("AndroidManifest.xml", b"<manifest/>")
                        if aar_ffi is not None:
                            package.writestr("jni/arm64-v8a/libaether_mobile_ffi.so", aar_ffi)
            bash = r"C:\Program Files\Git\bin\bash.exe" if os.name == "nt" else "/bin/bash"
            return subprocess.run(
                [bash, "--noprofile", "--norc", "-c", 'export TMPDIR="$PWD"\n' + textwrap.dedent(commands)],
                cwd=tmp, env={**os.environ, "ANDROID_NDK_HOME": "unused"}, capture_output=True,
                stdin=subprocess.DEVNULL, timeout=10, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
            ).returncode

    def test_apk_requires_ffi_even_when_jna_is_packaged(self):
        for workflow in ("ci.yml", "release.yml"):
            with self.subTest(workflow=workflow):
                self.assertEqual(self.check_package(workflow, b"ffi"), 0)
                self.assertNotEqual(self.check_package(workflow, None), 0)
                self.assertNotEqual(self.check_package(workflow, b""), 0)

    def test_sdk_requires_release_aar_with_nonempty_ffi(self):
        for workflow in ("ci.yml", "release.yml"):
            with self.subTest(workflow=workflow):
                self.assertEqual(self.check_package(workflow, b"ffi", sdk=True, aar_ffi=b"ffi"), 0)
                self.assertNotEqual(self.check_package(workflow, b"ffi", sdk=True, omit_aar=True), 0)
                self.assertNotEqual(self.check_package(workflow, b"ffi", sdk=True), 0)
                self.assertNotEqual(self.check_package(workflow, b"ffi", sdk=True, aar_ffi=b""), 0)


class WorkflowSupplyChainRegression(unittest.TestCase):
    def test_external_actions_are_sha_pinned(self):
        workflows = sorted((ROOT / ".github/workflows").rglob("*.y*ml"))
        pinned = re.compile(
            r"^\s*(?:-\s+)?uses:\s+([^\s@]+)@([0-9a-f]{40})\s+#\s+(v?\d+\.\d+\.\d+)\s*$"
        )
        for workflow in workflows:
            for lineno, line in enumerate(workflow.read_text(encoding="utf-8").splitlines(), 1):
                if "uses:" not in line or line.lstrip().startswith("#"):
                    continue
                if re.match(r"^\s*(?:-\s+)?uses:\s+\./", line):
                    continue
                with self.subTest(file=workflow.name, line=lineno, content=line.strip()):
                    self.assertRegex(line, pinned)

    def test_rust_toolchain_matches_manifest(self):
        manifest = (ROOT / "rust-toolchain.toml").read_text(encoding="utf-8")
        channel = re.search(r'^channel\s*=\s*"([^"]+)"\s*$', manifest, re.MULTILINE)
        self.assertIsNotNone(channel)
        version = channel.group(1)
        pattern = re.compile(
            r"^\s*(?:-\s+)?uses:\s+dtolnay/rust-toolchain@([0-9a-f]{40})\s+#\s+(\S+)\s*$"
        )
        found = 0
        for workflow in sorted((ROOT / ".github/workflows").rglob("*.y*ml")):
            for lineno, line in enumerate(workflow.read_text(encoding="utf-8").splitlines(), 1):
                if "dtolnay/rust-toolchain@" not in line:
                    continue
                found += 1
                match = pattern.match(line)
                with self.subTest(file=workflow.name, line=lineno):
                    self.assertIsNotNone(match, line)
                    self.assertEqual(match.group(2), version)
                    # The pinned commit must install this exact version, not just carry the comment.
                    self.assertEqual(DTOLNAY_PINNED_TOOLCHAINS.get(match.group(1)), version)
        self.assertGreater(found, 0)

    def test_workflows_declare_top_level_permissions(self):
        for workflow in sorted((ROOT / ".github/workflows").rglob("*.y*ml")):
            text = workflow.read_text(encoding="utf-8")
            with self.subTest(workflow=workflow.name):
                self.assertRegex(text, r"(?m)^permissions:\n(?:  [a-z-]+: (?:read|write|none)\n)+")

    def test_auto_release_least_privilege(self):
        text = (ROOT / ".github/workflows/auto-release.yml").read_text(encoding="utf-8")
        top = text.split("\njobs:\n", 1)[0].rsplit("\npermissions:\n", 1)[1]
        self.assertEqual(top.strip(), "contents: read")

        def job_block(name):
            match = re.search(rf"(?ms)^  {name}:\n(.*?)(?=\Z|^  \S)", text)
            self.assertIsNotNone(match, name)
            return match.group(1)

        prepare = job_block("prepare")
        self.assertIn("contents: write", prepare)
        self.assertNotIn("id-token: write", prepare)
        self.assertNotIn("attestations: write", prepare)
        for job in ("publish-app", "publish-sdk"):
            block = job_block(job)
            self.assertIn("permissions:\n", block)
            for key in ("contents: write", "id-token: write", "attestations: write"):
                self.assertIn(key, block)
        npm = job_block("publish-npm-direct")
        self.assertIn("contents: read", npm)
        self.assertIn("id-token: write", npm)
        self.assertNotIn("attestations: write", npm)

    def test_jobs_that_push_keep_checkout_credentials(self):
        def job_blocks(text):
            body = text.split("\njobs:\n", 1)[1]
            parts = re.split(r"(?m)^  ([A-Za-z0-9_-]+):\s*$", body)
            return dict(zip(parts[1::2], parts[2::2]))

        pushers = []
        for workflow in sorted((ROOT / ".github/workflows").rglob("*.y*ml")):
            for name, block in job_blocks(workflow.read_text(encoding="utf-8")).items():
                if "git push" not in block:
                    continue
                pushers.append(f"{workflow.name}:{name}")
                with self.subTest(workflow=workflow.name, job=name):
                    self.assertIn("contents: write", block)
                    self.assertIsNone(
                        PERSIST_CREDENTIALS_FALSE_RE.search(block),
                        f"{workflow.name}:{name} disables checkout persist-credentials",
                    )
        self.assertIn("auto-release.yml:prepare", pushers)

    def test_persist_credentials_false_variants_are_detected(self):
        for block in (
            "with:\n  persist-credentials: false\n",
            'with:\n  persist-credentials: "false"\n',
            "with:\n  persist-credentials: 'false'\n",
            "with:\n  persist-credentials:  false  \n",
            "with:\n  persist-credentials : false # comment\n",
            "with:\n  persist-credentials: False\n",
        ):
            with self.subTest(block=block):
                self.assertIsNotNone(PERSIST_CREDENTIALS_FALSE_RE.search(block))
        for block in (
            "with:\n  persist-credentials: true\n",
            "with:\n  fetch-depth: 0\n",
            "with:\n  persist-credentials-extra: false\n",
        ):
            with self.subTest(block=block):
                self.assertIsNone(PERSIST_CREDENTIALS_FALSE_RE.search(block))

    def test_fast_gate_runs_sdk_version_consistency_verifier(self):
        ci = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        job = ci.split("\njobs:\n", 1)[1]
        match = re.search(r"(?ms)^  fast-gate:\n(.*?)(?=^  \S|\Z)", job)
        self.assertIsNotNone(match)
        steps = re.split(r"(?m)^      - ", match.group(1))
        runs = [
            step
            for step in steps
            if re.search(r"(?m)^\s*run:\s*node scripts/verify-ux-docs\.mjs\s*$", step)
        ]
        self.assertEqual(len(runs), 1)
        self.assertRegex(runs[0], r"(?m)^name:\s+\S")
        self.assertNotRegex(runs[0], r"(?m)^\s+(?:if|continue-on-error):")

    def test_fast_gate_runs_e2e_reference_gates(self):
        ci = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        job = ci.split("\njobs:\n", 1)[1]
        match = re.search(r"(?ms)^  fast-gate:\n(.*?)(?=^  \S|\Z)", job)
        self.assertIsNotNone(match)
        steps = re.split(r"(?m)^      - ", match.group(1))
        checkout = [step for step in steps if "actions/checkout@" in step]
        self.assertEqual(len(checkout), 1)
        self.assertIn("fetch-depth: 0", checkout[0])
        for command in (
            "node scripts/e2e/check-external-refs.mjs --json",
            "node --test scripts/e2e/e2e.test.mjs",
        ):
            with self.subTest(command=command):
                runs = [
                    step
                    for step in steps
                    if re.search(rf"(?m)^\s*run:\s*{re.escape(command)}\s*$", step)
                ]
                self.assertEqual(len(runs), 1, command)
                self.assertRegex(runs[0], r"(?m)^name:\s+\S")
                self.assertNotRegex(runs[0], r"(?m)^\s+(?:if|continue-on-error):")
                self.assertNotIn("|| true", runs[0])


class PerfWorkflowRegression(unittest.TestCase):
    def test_scheduled_perf_workflow_never_waits_on_unprovisioned_runner(self):
        nightly = (ROOT / ".github/workflows/perf-nightly.yml").read_text(encoding="utf-8")
        self.assertRegex(nightly, r"(?m)^  schedule:\n")
        jobs = nightly.split("\njobs:\n", 1)[1]
        self.assertIn("runs-on: ubuntu-24.04", jobs)
        self.assertNotIn("self-hosted", jobs)
        self.assertNotIn("aether-perf-hardware", jobs)
        self.assertIn("python3 -I scripts/verify.py --static-only", jobs)
        self.assertIn("--validate-only", jobs)
        self.assertIn("node --test scripts/tests/perf-harness.test.mjs", jobs)

    def test_hardware_benchmark_is_manual_only_and_never_fake_passes(self):
        workflow = (ROOT / ".github/workflows/perf-hardware.yml").read_text(encoding="utf-8")
        triggers, jobs = workflow.split("\njobs:\n", 1)
        self.assertRegex(triggers, r"(?m)^  workflow_dispatch:\n")
        for forbidden in ("schedule:", "pull_request:", "push:"):
            self.assertNotIn(forbidden, triggers)
        self.assertRegex(jobs, r"(?m)^    runs-on: \[self-hosted, aether-perf-hardware\]$")
        self.assertIn("--hardware-runner", jobs)
        self.assertIn("node scripts/perf/check-gate.mjs artifacts/perf/ci-result.json", jobs)
        self.assertNotIn("--validate-only", jobs)
        self.assertNotIn("continue-on-error", jobs)
        self.assertNotRegex(jobs, r"(?mi)^\s*if:\s*(?:false|\$\{\{\s*false\s*\}\})\s*$")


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
        (self.repo / ".harness").mkdir()
        self.manifest = self.repo / ".harness/skills.json"
        shutil.copy(ROOT / ".harness/skills.json", self.manifest)
        shutil.copy(ROOT / "AGENTS.md", self.repo / "AGENTS.md")
        self.shell = self.repo / "apps/desktop-tauri/src/demo.rs"
        self.shell.parent.mkdir(parents=True)
        self.shell.write_text("fn original() {}\n")
        self.base = self.commit("initial fixture")

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.repo, text=True).strip()

    def commit(self, subject):
        self.git("add", ".")
        self.git("commit", "-qm", subject)
        return self.git("rev-parse", "HEAD")

    def run_step(self, subject, branch="fix/relay-reconnect", base=None):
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
                 "BASE": base or self.base, "HEAD": head, "AETHER_PR_BRANCH": branch},
            cwd=self.repo, capture_output=True, text=True,
        )
        return result.returncode, result.stdout + result.stderr

    def test_invalid_branch_is_rejected_by_base(self):
        self.shell.write_text("fn changed() {}\n")
        code, log = self.run_step("fix: reconnect", branch="fix/relay/reconnect")
        self.assertEqual(code, 1, log)
        self.assertIn("invalid PR branch", log)

    def test_missing_base_fails_closed(self):
        self.shell.write_text("fn changed() {}\n")
        code, log = self.run_step("fix: reconnect", base="0" * 40)
        self.assertNotEqual(code, 0, log)
        self.assertNotIn("PASS [meta-gate]", log)

    def test_bad_commit_cannot_hide_behind_a_valid_tip(self):
        self.shell.write_text("fn first() {}\n")
        bad = self.commit("Merge this change")
        self.shell.write_text("fn final_change() {}\n")
        code, log = self.run_step("fix(core)!: 重新连接")
        self.assertEqual(code, 1, log)
        self.assertIn(bad[:12], log)

    def test_real_merge_is_exempt_but_parents_are_checked(self):
        self.git("checkout", "-qb", "test/side")
        self.shell.write_text("fn side() {}\n")
        self.commit("test(core): exercise a reconnect")
        self.git("checkout", "-qb", "fix/reconnect", self.base)
        (self.repo / "notes.md").write_text("initial")
        self.commit("docs: document reconnects")
        self.git("merge", "--no-ff", "-qm", "Automatic merge", "test/side")
        (self.repo / "notes.md").write_text("updated")
        code, log = self.run_step("fix(core)!: 重新连接")
        self.assertEqual(code, 0, log)

    def test_governance_branch_merge_still_needs_governance_prefix(self):
        self.git("checkout", "-qb", "ci/side")
        (self.repo / "scripts/verify.py").write_text("# revised checks\n")
        self.commit("ci: update verifier")
        self.git("checkout", "-qb", "ci/gates", self.base)
        (self.repo / "notes.md").write_text("initial")
        self.commit("ci: explain verification")
        self.git("merge", "--no-ff", "-qm", "Automatic merge", "ci/side")
        (self.repo / "notes.md").write_text("updated")
        code, log = self.run_step("ci: finish verification", branch="ci/gates")
        self.assertEqual(code, 1, log)
        self.assertIn("without governance commit subject", log)

    def test_body_does_not_repair_an_empty_summary(self):
        self.shell.write_text("fn changed() {}\n")
        code, log = self.run_step("fix:\nthis is the body")
        self.assertEqual(code, 1, log)
        self.assertIn("expected type", log)

    def test_trailing_non_ascii_space_is_part_of_the_branch(self):
        self.shell.write_text("fn changed() {}\n")
        code, log = self.run_step("fix: #123", branch="fix/relay\u00a0")
        self.assertEqual(code, 1, log)
        self.assertIn("invalid PR branch", log)

    def test_branch_and_title_formats(self):
        import runpy
        rules = runpy.run_path(str(ROOT / "scripts" / "meta_gate.py"))
        for branch in ("fix/relay-reconnect", "ci/branch-checks", "docs/v2", "perf/2x"):
            self.assertTrue(rules["valid_branch"](branch), branch)
        for branch in ("", "fix", "fix/", "fix/123", "fix/12-34", "fix/A", "Fix/a",
                       "fix/中文", "fix/a b", "fix/a_b", "fix/a/b", "fix//a", "fix/a--b",
                       "fix/-a", "fix/a-", "fix／a", "fix/a\n", "agent/fix/a", "author/a",
                       "origin/fix/a", "refs/heads/fix/a"):
            self.assertFalse(rules["valid_branch"](branch), branch)
        for title in ("fix: #123", "feat: 连接", "fix!: change", "test(ffi)!: test migration",
                      "ci: validate", "chore(harness): check", "build(gate): verify"):
            self.assertTrue(rules["valid_title"](title), title)
        for title in ("change: issue", "fix: ", "fix:  ", "fix:no space", "fix( ): empty",
                      "fix(): empty", "feat:  extra space", "feat: \t", "Fix: case",
                      "Merge branch", "fix: \nbody", "fix(scope: no closing parenthesis"):
            self.assertFalse(rules["valid_title"](title), title)

    def test_skill_manifest_contract(self):
        original = json.loads(self.manifest.read_text(encoding="utf-8"))
        skills = original["skills"]
        for case, data in [
            ("valid", original),
            ("schema", dict(original, schema=True)),
            ("missing", dict(original, skills={})),
            ("extra", dict(original, skills={**skills, "unexpected": "a" * 64})),
            ("short", dict(original, skills={**skills, "skill-evaluator": "a" * 63})),
            ("duplicate", '{"schema": 1, ' + json.dumps(original)[1:]),
            ("version", dict(original, skills={**skills, "skill-evaluator": "A" * 64})),
            ("escape", dict(original, guide="../AGENTS.md")),
            ("wrong check", dict(original, check="scripts/meta_gate.py")),
            ("malformed", "{"),
            ("deleted", None),
        ]:
            with self.subTest(case=case):
                if data is None:
                    self.manifest.unlink()
                else:
                    self.manifest.write_text(data if isinstance(data, str) else json.dumps(data))
                result = subprocess.run(
                    [sys.executable, "-I", "scripts/verify.py", "--static-only"],
                    cwd=self.repo, capture_output=True, text=True, timeout=10,
                )
                self.assertEqual(result.returncode, 0 if case == "valid" else 1, result.stderr)
                if case != "valid":
                    self.assertIn(".harness/skills.json", result.stderr)

    def test_trusted_gate_requires_guide_link(self):
        (self.repo / "AGENTS.md").write_text("Missing link\n")
        (self.repo / "scripts/verify.py").write_text("def run_static_guards(): pass\n")
        code, log = self.run_step("chore(harness): change guide")
        self.assertEqual(code, 1, log)
        self.assertIn(".harness/skills.json", log)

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
