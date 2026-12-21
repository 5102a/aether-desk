"""Offline contract tests for deploy/relay/aether-relay-deploy.sh (NET-04).

All tests use isolated temporary directories and synthetic tool shims injected through
BASH_ENV. Nothing touches a real Docker daemon, network, public relay, host service,
desktop session or the user's real configuration.
"""

from __future__ import annotations

import json
import os
import pathlib
import re
import shutil
import subprocess
import tempfile
import unittest

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
SCRIPT = REPO_ROOT / "deploy" / "relay" / "aether-relay-deploy.sh"
TOML_TEMPLATE = REPO_ROOT / "deploy" / "relay" / "iroh-relay.toml"
COMPOSE_TEMPLATE = REPO_ROOT / "deploy" / "relay" / "docker-compose.yml"

DOMAIN = "relay.aetherdesk.test"
EMAIL = "ops@aetherdesk.test"
LOCAL_IP = "203.0.113.10"
TOKEN_A = ("a1b2c3d4" * 8)
TOKEN_B = ("9f8e7d6c" * 8)
TOKEN_C = ("00112233" * 8)
HEX64_RE = re.compile(r"[0-9a-f]{64}")

FAKES_SH = r'''
# Synthetic tool shims for offline NET-04 relay deploy tests.
docker() {
  printf 'docker %s\n' "$*" >> "$FAKE_STATE/docker_calls.log"
  local sub="${1:-}"
  case "$sub" in
    info)
      if [ -f "$FAKE_STATE/docker_info_fail" ]; then
        local m
        m=$(cat "$FAKE_STATE/docker_info_fail")
        if [ "$m" = "127" ]; then return 127; fi
        return 1
      fi
      echo "fake docker info ok"
      return 0
      ;;
    compose)
      if [ "${2:-}" = "version" ]; then
        if [ -f "$FAKE_STATE/compose_fail" ]; then
          local m
          m=$(cat "$FAKE_STATE/compose_fail")
          if [ "$m" = "127" ]; then return 127; fi
          return 1
        fi
        echo "Docker Compose version v2.29.0-fake"
        return 0
      fi
      case " $* " in
        *" up "*)
          if [ -f "$FAKE_STATE/compose_up_fail" ]; then
            echo "fake compose up failed" >&2
            if [ -f "$FAKE_STATE/compose_up_leak" ]; then
              cat "$FAKE_STATE/compose_up_leak" >&2
            fi
            return 1
          fi
          if [ -f .env ]; then
            grep '^IROH_RELAY_ACCESS_TOKEN=' .env > "$FAKE_STATE/container.env" || true
          fi
          if [ ! -f "$FAKE_STATE/container_ids" ]; then
            echo "cid-fake-0001" > "$FAKE_STATE/container_ids"
          fi
          echo "true" > "$FAKE_STATE/container.running"
          echo "running" > "$FAKE_STATE/container.status"
          echo "/aether-iroh-relay" > "$FAKE_STATE/container.name"
          echo "n0computer/iroh-relay:v1.6.0" > "$FAKE_STATE/container.image"
          if [ ! -f "$FAKE_STATE/compose_skip_ports" ]; then
            printf '%s' '{"80/tcp":[{"HostIp":"0.0.0.0","HostPort":"80"}],"443/tcp":[{"HostIp":"0.0.0.0","HostPort":"443"}],"7842/udp":[{"HostIp":"0.0.0.0","HostPort":"7842"}]}' > "$FAKE_STATE/container.ports"
            echo "80 443" > "$FAKE_STATE/tcp_ports"
            echo "7842" > "$FAKE_STATE/udp_ports"
          fi
          echo "fake compose up ok"
          return 0
          ;;
      esac
      return 1
      ;;
    ps)
      if [ -f "$FAKE_STATE/container_ids" ]; then
        cat "$FAKE_STATE/container_ids"
      fi
      return 0
      ;;
    inspect)
      local fmt="${3:-}"
      if [ ! -f "$FAKE_STATE/container_ids" ]; then
        return 1
      fi
      case "$fmt" in
        *"State.Status"*) cat "$FAKE_STATE/container.status" 2>/dev/null || echo unknown ;;
        *"State.Running"*) cat "$FAKE_STATE/container.running" 2>/dev/null || echo false ;;
        *"Config.Image"*) cat "$FAKE_STATE/container.image" 2>/dev/null || echo none ;;
        *"NetworkSettings.Ports"*) if [ -f "$FAKE_STATE/container.ports" ]; then cat "$FAKE_STATE/container.ports"; else echo '{}'; fi ;;
        *"Config.Env"*) if [ -f "$FAKE_STATE/container.env" ]; then cat "$FAKE_STATE/container.env"; fi ;;
        *"Name"*) cat "$FAKE_STATE/container.name" 2>/dev/null || echo /none ;;
        *) echo "" ;;
      esac
      return 0
      ;;
  esac
  return 1
}

ss() {
  printf 'ss %s\n' "$*" >> "$FAKE_STATE/ss_calls.log"
  if [ -f "$FAKE_STATE/ss_missing" ]; then
    return 127
  fi
  case "$*" in
    *"-ltn"*)
      local p
      for p in $(cat "$FAKE_STATE/tcp_ports" 2>/dev/null); do
        echo "LISTEN 0 4096 0.0.0.0:$p 0.0.0.0:*"
      done
      ;;
    *"-lun"*)
      local p
      for p in $(cat "$FAKE_STATE/udp_ports" 2>/dev/null); do
        echo "UNCONN 0 0 0.0.0.0:$p 0.0.0.0:*"
      done
      ;;
  esac
  return 0
}

getent() {
  if [ -f "$FAKE_STATE/getent_missing" ]; then
    return 127
  fi
  local db="${1:-}" name="${2:-}"
  if [ "$db" = "ahosts" ] || [ "$db" = "hosts" ]; then
    if [ -f "$FAKE_STATE/dns_ips" ]; then
      local ips ip
      ips=$(cat "$FAKE_STATE/dns_ips")
      if [ -z "$ips" ]; then
        return 2
      fi
      for ip in $ips; do
        echo "$ip STREAM $name"
      done
      return 0
    fi
  fi
  return 2
}

ip() {
  local ip
  for ip in $(cat "$FAKE_STATE/local_ips" 2>/dev/null); do
    echo "2: eth0    inet $ip/24 brd 0.0.0.0 scope global eth0"
  done
  return 0
}

hostname() {
  cat "$FAKE_STATE/local_ips" 2>/dev/null || true
  return 0
}

openssl() {
  printf 'openssl %s\n' "$*" >> "$FAKE_STATE/openssl_calls.log"
  case "${1:-}" in
    rand)
      local n
      n=$(cat "$FAKE_STATE/token_counter" 2>/dev/null || echo 0)
      n=$((n + 1))
      echo "$n" > "$FAKE_STATE/token_counter"
      printf 'cafe%.0s' {1..15}
      printf '%04x\n' "$n"
      return 0
      ;;
    s_client)
      local mode="ok"
      [ -f "$FAKE_STATE/tls_sclient_mode" ] && mode=$(cat "$FAKE_STATE/tls_sclient_mode")
      if [ "$mode" = "ok" ]; then
        echo "-----BEGIN CERTIFICATE-----"
        echo "FAKECERT"
        echo "-----END CERTIFICATE-----"
        return 0
      fi
      return 1
      ;;
    x509)
      local mode="ok"
      [ -f "$FAKE_STATE/tls_x509_mode" ] && mode=$(cat "$FAKE_STATE/tls_x509_mode")
      case "$mode" in
        ok)
          echo "X509v3 Subject Alternative Name:"
          echo "    DNS:$(cat "$FAKE_STATE/expected_domain" 2>/dev/null || echo relay.aetherdesk.test)"
          return 0
          ;;
        expiring)
          return 1
          ;;
        san_mismatch)
          echo "X509v3 Subject Alternative Name:"
          echo "    DNS:other.aetherdesk.test"
          return 0
          ;;
      esac
      return 1
      ;;
  esac
  return 127
}

curl() {
  printf 'curl %s\n' "$*" >> "$FAKE_STATE/curl_calls.log"
  local url="${!#}"
  local mode="200"
  case "$url" in
    */ping) mode=$(cat "$FAKE_STATE/curl_ping_mode" 2>/dev/null || echo 200) ;;
    */relay) mode=$(cat "$FAKE_STATE/curl_relay_mode" 2>/dev/null || echo 400) ;;
  esac
  case "$mode" in
    down) printf '000'; return 7 ;;
    *) printf '%s' "$mode"; return 0 ;;
  esac
}

stat() {
  if [ "${1:-}" = "-c" ] && [ "${2:-}" = "%a" ] && [ -n "${3:-}" ]; then
    local p="$3" stored
    if [ -f "$FAKE_STATE/token_file_path" ]; then
      stored=$(cat "$FAKE_STATE/token_file_path")
      if [ "$p" = "$stored" ] && [ -f "$FAKE_STATE/token_file_mode" ]; then
        cat "$FAKE_STATE/token_file_mode"
        return 0
      fi
    fi
    case "$p" in
      */.env)
        if [ -f "$FAKE_STATE/env_mode_override" ]; then
          cat "$FAKE_STATE/env_mode_override"
        else
          echo "600"
        fi
        return 0
        ;;
      *.env.bak|*.bak)
        echo "600"
        return 0
        ;;
    esac
    command stat -c %a "$p"
    return $?
  fi
  command stat "$@"
}
'''


def find_bash() -> str | None:
    if os.name == "nt":
        candidates = [
            os.environ.get("AETHER_RELAY_TEST_BASH"),
            r"C:\Program Files\Git\bin\bash.exe",
            r"C:\Program Files\Git\usr\bin\bash.exe",
            shutil.which("bash"),
        ]
        for candidate in candidates:
            if candidate and os.path.isfile(candidate):
                return candidate
        return None
    return shutil.which("bash")


def bash_path(path: pathlib.Path | str) -> str:
    text = str(path).replace("\\", "/")
    match = re.match(r"^([A-Za-z]):/(.*)$", text)
    if match:
        return f"/{match.group(1).lower()}/{match.group(2)}"
    return text


BASH = find_bash()


@unittest.skipUnless(BASH, "bash is required for relay deploy contract tests")
class RelayDeployContractTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory(prefix="net04-relay-")
        self.tmp = pathlib.Path(self._tmp.name)
        self.state = self.tmp / "fake-state"
        self.state.mkdir()
        self.stack = self.tmp / "stack"
        self.fakes_path = self.tmp / "fakes.sh"
        self.fakes_path.write_text(FAKES_SH, encoding="utf-8", newline="\n")
        self.state_bash = bash_path(self.state)
        self.stack_bash = bash_path(self.stack)
        (self.state / "dns_ips").write_text(LOCAL_IP + "\n", encoding="utf-8")
        (self.state / "local_ips").write_text(LOCAL_IP + "\n", encoding="utf-8")
        (self.state / "expected_domain").write_text(DOMAIN + "\n", encoding="utf-8")
        (self.state / "tcp_ports").write_text("", encoding="utf-8")
        (self.state / "udp_ports").write_text("", encoding="utf-8")

    def tearDown(self) -> None:
        self._tmp.cleanup()

    # -- helpers ---------------------------------------------------------

    def state_file(self, name: str) -> pathlib.Path:
        return self.state / name

    def write_state(self, name: str, value: str) -> None:
        (self.state / name).write_text(value, encoding="utf-8", newline="\n")

    def env(self, extra: dict[str, str] | None = None) -> dict[str, str]:
        env = os.environ.copy()
        env["BASH_ENV"] = bash_path(self.fakes_path)
        env["FAKE_STATE"] = self.state_bash
        if extra:
            env.update(extra)
        return env

    def run_script(
        self, *args: str, extra_env: dict[str, str] | None = None, timeout: int = 40
    ) -> subprocess.CompletedProcess[str]:
        assert BASH is not None
        return subprocess.run(
            [BASH, bash_path(SCRIPT), *args],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            env=self.env(extra_env),
            timeout=timeout,
        )

    def deploy_args(self, *extra: str) -> list[str]:
        return [
            "deploy",
            "--domain",
            DOMAIN,
            "--acme-email",
            EMAIL,
            "--stack-dir",
            self.stack_bash,
            *extra,
        ]

    def health_args(self, *extra: str) -> list[str]:
        return ["health", "--stack-dir", self.stack_bash, *extra]

    def deploy_ok(self, *extra: str, extra_env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
        proc = self.run_script(*self.deploy_args(*extra), extra_env=extra_env)
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        return proc

    def env_token(self) -> str:
        raw = (self.stack / ".env").read_text(encoding="utf-8")
        match = re.search(r"^IROH_RELAY_ACCESS_TOKEN=(.+)$", raw, flags=re.MULTILINE)
        self.assertIsNotNone(match, raw)
        return match.group(1).strip()

    def docker_calls(self) -> str:
        path = self.state / "docker_calls.log"
        return path.read_text(encoding="utf-8") if path.exists() else ""

    def container_count(self) -> int:
        path = self.state / "container_ids"
        if not path.exists():
            return 0
        return len([line for line in path.read_text(encoding="utf-8").splitlines() if line.strip()])

    # -- command generation ---------------------------------------------

    def test_command_generates_single_line_without_secret(self) -> None:
        proc = self.run_script(
            "command", "--domain", DOMAIN, "--acme-email", EMAIL,
            extra_env={"MY_RELAY_TOKEN": TOKEN_A},
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        lines = [line for line in proc.stdout.splitlines() if line.strip()]
        self.assertEqual(len(lines), 1, proc.stdout)
        cmd = lines[0]
        self.assertIn("| ssh -o BatchMode=yes 'root@" + DOMAIN + "'", cmd)
        self.assertIn("--token-source generate", cmd)
        self.assertIn("--acme-email " + EMAIL, cmd)
        self.assertIn("--exclude='.env'", cmd)
        self.assertNotIn(TOKEN_A, proc.stdout + proc.stderr)
        self.assertNotIn("IROH_RELAY_ACCESS_TOKEN=", cmd)

        proc_json = self.run_script(
            "command", "--domain", DOMAIN, "--acme-email", EMAIL, "--json"
        )
        self.assertEqual(proc_json.returncode, 0, proc_json.stderr)
        payload = json.loads(proc_json.stdout)
        self.assertFalse(payload["contains_secret"])
        self.assertEqual(payload["mode"], "ssh")
        self.assertEqual(payload["command"], cmd)

    def test_command_supports_local_server_and_env_token_source(self) -> None:
        local = self.run_script(
            "command", "--domain", DOMAIN, "--acme-email", EMAIL, "--mode", "local"
        )
        self.assertEqual(local.returncode, 0, local.stderr)
        self.assertIn("sudo bash", local.stdout)
        self.assertNotIn("| ssh", local.stdout)

        remote = self.run_script(
            "command", "--domain", DOMAIN, "--acme-email", EMAIL,
            "--server", "deploy@" + LOCAL_IP,
            "--token-source", "env:MY_RELAY_TOKEN",
            "--expect-ip", LOCAL_IP,
        )
        self.assertEqual(remote.returncode, 0, remote.stderr)
        self.assertIn("'deploy@" + LOCAL_IP + "'", remote.stdout)
        self.assertIn("--token-source env:MY_RELAY_TOKEN", remote.stdout)
        self.assertIn("--expect-ip " + LOCAL_IP, remote.stdout)

    def test_command_rejects_bad_parameters_and_never_echoes_unknown_values(self) -> None:
        missing = self.run_script("command", "--domain", DOMAIN)
        self.assertEqual(missing.returncode, 2)
        self.assertIn("invalid_arguments", missing.stderr)

        placeholder = self.run_script(
            "command", "--domain", "relay.example.com", "--acme-email", EMAIL
        )
        self.assertEqual(placeholder.returncode, 2)
        self.assertIn("[domain_placeholder]", placeholder.stderr)
        self.assertIn("remediation:", placeholder.stderr)

        bad_ip = self.run_script(
            "command", "--domain", "203.0.113.10", "--acme-email", EMAIL
        )
        self.assertEqual(bad_ip.returncode, 2)
        self.assertIn("[invalid_domain]", bad_ip.stderr)

        bad_email = self.run_script(
            "command", "--domain", DOMAIN, "--acme-email", "admin@example.com"
        )
        self.assertEqual(bad_email.returncode, 2)
        self.assertIn("[acme_email_placeholder]", bad_email.stderr)

        bad_source = self.run_script(
            "command", "--domain", DOMAIN, "--acme-email", EMAIL,
            "--token-source", "file:relative/path",
        )
        self.assertEqual(bad_source.returncode, 2)
        self.assertIn("[invalid_token_source]", bad_source.stderr)

        # Red check: an accidental token value passed as an option must not be echoed.
        unknown = self.run_script(
            "command", "--domain", DOMAIN, "--acme-email", EMAIL,
            "--token", TOKEN_A,
        )
        self.assertEqual(unknown.returncode, 2)
        self.assertNotIn(TOKEN_A, unknown.stdout + unknown.stderr)

    # -- deploy positive / idempotency -----------------------------------

    def test_deploy_writes_files_renders_config_and_repeat_is_idempotent(self) -> None:
        first = self.deploy_ok()
        self.assertIn("status: deployed", first.stdout)
        self.assertIn("config: written", first.stdout)
        self.assertIn("env: written", first.stdout)
        token = self.env_token()
        self.assertRegex(token, r"^[0-9a-f]{64}$")
        self.assertNotIn(token, first.stdout + first.stderr)

        toml_text = (self.stack / "iroh-relay.toml").read_text(encoding="utf-8")
        self.assertIn(f'relay_urls = ["https://{DOMAIN}/"]', toml_text)
        self.assertIn(f'hostname = ["{DOMAIN}"]', toml_text)
        self.assertIn(f'contact = "{EMAIL}"', toml_text)
        self.assertNotIn("relay.example.com", toml_text)
        self.assertNotIn("admin@example.com", toml_text)
        self.assertNotIn(token, toml_text)
        compose_text = (self.stack / "docker-compose.yml").read_text(encoding="utf-8")
        self.assertEqual(
            compose_text.replace("\r\n", "\n"),
            COMPOSE_TEMPLATE.read_text(encoding="utf-8").replace("\r\n", "\n"),
        )
        state_text = (self.stack / "deploy-state.json").read_text(encoding="utf-8")
        state = json.loads(state_text)
        self.assertEqual(state["schema"], "aether-relay-deploy/v1")
        self.assertEqual(state["domain"], DOMAIN)
        self.assertEqual(state["acme_email"], EMAIL)
        self.assertEqual(state["token_source"], "generate")
        self.assertNotIn(token, state_text)
        self.assertEqual(self.container_count(), 1)
        calls = self.docker_calls()
        self.assertIn("compose --project-name aether-relay --env-file .env -f docker-compose.yml up -d", calls)
        self.assertNotIn(token, calls)

        snapshot = {
            name: (self.stack / name).read_bytes()
            for name in ("iroh-relay.toml", "docker-compose.yml", ".env", "deploy-state.json")
        }
        second = self.deploy_ok()
        self.assertIn("status: unchanged", second.stdout)
        self.assertIn("config: unchanged", second.stdout)
        self.assertIn("env: preserved", second.stdout)
        self.assertEqual(self.env_token(), token)
        self.assertEqual(self.container_count(), 1)
        for name, content in snapshot.items():
            self.assertEqual((self.stack / name).read_bytes(), content, name)
        self.assertNotIn(token, second.stdout + second.stderr)
        self.assertNotIn(token, self.docker_calls())

    def test_repeat_deploy_reconciles_stopped_container_without_duplication(self) -> None:
        self.deploy_ok()
        self.write_state("container.running", "false")
        self.write_state("container.status", "exited")
        # A stopped container releases its listeners.
        self.write_state("tcp_ports", "")
        self.write_state("udp_ports", "")
        proc = self.deploy_ok()
        self.assertIn("status: deployed", proc.stdout)
        self.assertEqual((self.state / "container.running").read_text(encoding="utf-8").strip(), "true")
        self.assertEqual(self.container_count(), 1)

    # -- preconditions ----------------------------------------------------

    def test_preflight_blocks_dns_mismatch_without_touching_stack(self) -> None:
        self.write_state("dns_ips", "203.0.113.99\n")
        proc = self.run_script(*self.deploy_args())
        self.assertEqual(proc.returncode, 2, proc.stdout + proc.stderr)
        self.assertIn("[dns_mismatch]", proc.stderr)
        self.assertIn("remediation:", proc.stderr)
        self.assertFalse(self.stack.exists())
        self.assertEqual(self.container_count(), 0)

    def test_preflight_blocks_unresolved_dns_and_occupied_ports_and_compose_missing(self) -> None:
        self.write_state("dns_ips", "")
        self.write_state("tcp_ports", "80 443\n")
        self.write_state("udp_ports", "7842\n")
        self.write_state("compose_fail", "127")
        proc = self.run_script(*self.deploy_args())
        self.assertEqual(proc.returncode, 2)
        combined = proc.stdout + proc.stderr
        for code in (
            "[dns_unresolved]",
            "[port_80_tcp_busy]",
            "[port_443_tcp_busy]",
            "[port_7842_udp_busy]",
            "[compose_missing]",
        ):
            self.assertIn(code, combined)
        self.assertIn("remediation:", combined)
        self.assertFalse(self.stack.exists())
        self.assertEqual(self.container_count(), 0)

    def test_preflight_blocks_missing_docker_ss_and_dns_tool(self) -> None:
        self.write_state("docker_info_fail", "127")
        docker_missing = self.run_script(*self.deploy_args())
        self.assertEqual(docker_missing.returncode, 2)
        self.assertIn("[docker_missing]", docker_missing.stderr)

        self.write_state("docker_info_fail", "1")
        docker_down = self.run_script(*self.deploy_args())
        self.assertEqual(docker_down.returncode, 2)
        self.assertIn("[docker_unavailable]", docker_down.stderr)

        (self.state / "docker_info_fail").unlink()
        self.write_state("ss_missing", "1")
        ss_missing = self.run_script(*self.deploy_args())
        self.assertEqual(ss_missing.returncode, 2)
        self.assertIn("[ss_missing]", ss_missing.stderr)
        self.assertFalse(self.stack.exists())

        (self.state / "ss_missing").unlink()
        self.write_state("getent_missing", "1")
        dns_missing = self.run_script(*self.deploy_args())
        self.assertEqual(dns_missing.returncode, 2)
        self.assertIn("[dns_tool_missing]", dns_missing.stderr)

    def test_preflight_repeat_with_running_relay_accepts_its_own_ports(self) -> None:
        self.deploy_ok()
        # Fake compose up left 80/443/7842 listening; running relay owns them.
        self.assertEqual((self.state / "tcp_ports").read_text(encoding="utf-8").split(), ["80", "443"])
        repeat = self.run_script(*self.deploy_args())
        self.assertEqual(repeat.returncode, 0, repeat.stderr + repeat.stdout)
        self.assertEqual(self.container_count(), 1)

    def test_deploy_json_blocked_output_is_structured(self) -> None:
        self.write_state("dns_ips", "203.0.113.77\n")
        proc = self.run_script(*self.deploy_args("--json"))
        self.assertEqual(proc.returncode, 2)
        payload = json.loads(proc.stdout)
        self.assertEqual(payload["status"], "blocked")
        codes = [b["code"] for b in payload["blockers"]]
        self.assertIn("dns_mismatch", codes)
        for blocker in payload["blockers"]:
            self.assertTrue(blocker["reason"])
            self.assertTrue(blocker["remediation"])

    # -- config preservation and token lifecycle -------------------------

    def test_config_drift_is_preserved_until_reconfigure_backs_up(self) -> None:
        self.deploy_ok()
        token = self.env_token()
        toml_path = self.stack / "iroh-relay.toml"
        original = toml_path.read_text(encoding="utf-8")
        drifted = original + "\n# manual edit\n"
        toml_path.write_text(drifted, encoding="utf-8", newline="\n")
        blocked = self.run_script(*self.deploy_args())
        self.assertEqual(blocked.returncode, 2)
        self.assertIn("[existing_config_differs]", blocked.stderr)
        self.assertEqual(toml_path.read_text(encoding="utf-8"), drifted)

        fixed = self.deploy_ok("--reconfigure")
        self.assertIn("status: deployed", fixed.stdout)
        self.assertEqual(toml_path.read_text(encoding="utf-8"), original)
        self.assertEqual((self.stack / "iroh-relay.toml.bak").read_text(encoding="utf-8"), drifted)
        self.assertEqual(self.env_token(), token)

    def test_token_conflict_and_rotate_never_prints_tokens(self) -> None:
        self.deploy_ok()
        old_token = self.env_token()
        env_b = {"MY_RELAY_TOKEN": TOKEN_B}

        conflict = self.run_script(
            *self.deploy_args("--token-source", "env:MY_RELAY_TOKEN"), extra_env=env_b
        )
        self.assertEqual(conflict.returncode, 2)
        combined = conflict.stdout + conflict.stderr
        self.assertIn("[token_conflict]", combined)
        self.assertNotIn(TOKEN_B, combined)
        self.assertNotIn(old_token, combined)
        self.assertEqual(self.env_token(), old_token)

        rotated = self.run_script(
            *self.deploy_args("--token-source", "env:MY_RELAY_TOKEN", "--rotate-token"),
            extra_env=env_b,
        )
        self.assertEqual(rotated.returncode, 0, rotated.stdout + rotated.stderr)
        combined = rotated.stdout + rotated.stderr
        self.assertIn("env: rotated", combined)
        self.assertNotIn(TOKEN_B, combined)
        self.assertNotIn(old_token, combined)
        self.assertEqual(self.env_token(), TOKEN_B)
        self.assertIn(f"IROH_RELAY_ACCESS_TOKEN={old_token}", (self.stack / ".env.bak").read_text(encoding="utf-8"))
        self.assertIn(f"IROH_RELAY_ACCESS_TOKEN={TOKEN_B}", (self.state / "container.env").read_text(encoding="utf-8"))
        self.assertNotIn(TOKEN_B, self.docker_calls())

        health = self.run_script(*self.health_args())
        self.assertEqual(health.returncode, 0, health.stdout + health.stderr)

    def test_file_token_source_enforces_permissions_and_never_leaks(self) -> None:
        token_file = self.tmp / "relay-token"
        token_file.write_text(TOKEN_C + "\n", encoding="utf-8", newline="\n")
        self.write_state("token_file_path", bash_path(token_file))
        self.write_state("token_file_mode", "600")
        proc = self.deploy_ok("--token-source", f"file:{bash_path(token_file)}")
        self.assertNotIn(TOKEN_C, proc.stdout + proc.stderr)
        self.assertEqual(self.env_token(), TOKEN_C)
        self.assertNotIn(TOKEN_C, self.docker_calls())
        self.assertNotIn(TOKEN_C, (self.stack / "deploy-state.json").read_text(encoding="utf-8"))

        self.write_state("token_file_mode", "644")
        loose = self.run_script(*self.deploy_args("--token-source", f"file:{bash_path(token_file)}"))
        self.assertEqual(loose.returncode, 2)
        self.assertIn("[token_file_permissions]", loose.stderr)
        self.assertIn("chmod 600", loose.stderr)
        self.assertNotIn(TOKEN_C, loose.stdout + loose.stderr)

        (self.state / "token_file_path").unlink()
        missing = self.run_script(*self.deploy_args("--token-source", f"file:{bash_path(self.tmp / 'absent-token')}"))
        self.assertEqual(missing.returncode, 2)
        self.assertIn("[token_file_missing]", missing.stderr)

    def test_env_token_missing_and_invalid_token_are_blocked_without_echo(self) -> None:
        missing = self.run_script(*self.deploy_args("--token-source", "env:ABSENT_RELAY_TOKEN"))
        self.assertEqual(missing.returncode, 2)
        self.assertIn("[token_env_missing]", missing.stderr)
        self.assertFalse(self.stack.exists())

        self.write_state("dns_ips", LOCAL_IP + "\n")
        invalid = self.run_script(
            *self.deploy_args("--token-source", "env:BAD_RELAY_TOKEN"),
            extra_env={"BAD_RELAY_TOKEN": "CHANGE_ME_short"},
        )
        self.assertEqual(invalid.returncode, 2)
        self.assertIn("[token_invalid]", invalid.stderr)
        self.assertNotIn("CHANGE_ME_short", invalid.stdout + invalid.stderr)
        self.assertFalse(self.stack.exists())

    def test_env_file_unexpected_requires_rotate(self) -> None:
        self.stack.mkdir(parents=True)
        (self.stack / ".env").write_text("OTHER=value\n", encoding="utf-8", newline="\n")
        blocked = self.run_script(*self.deploy_args())
        self.assertEqual(blocked.returncode, 2)
        self.assertIn("[env_file_unexpected]", blocked.stderr)
        self.assertEqual((self.stack / ".env").read_text(encoding="utf-8"), "OTHER=value\n")
        rotated = self.deploy_ok("--rotate-token")
        self.assertIn("env: rotated", rotated.stdout)
        self.assertEqual((self.stack / ".env.bak").read_text(encoding="utf-8"), "OTHER=value\n")
        self.assertRegex(self.env_token(), r"^[0-9a-f]{64}$")

    def test_token_never_leaks_to_stdout_argv_state_or_rendered_files(self) -> None:
        proc = self.run_script(
            *self.deploy_args("--token-source", "env:LEAK_TEST_TOKEN"),
            extra_env={"LEAK_TEST_TOKEN": TOKEN_A},
        )
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        haystacks = [
            proc.stdout,
            proc.stderr,
            self.docker_calls(),
            (self.state / "ss_calls.log").read_text(encoding="utf-8"),
            (self.stack / "deploy-state.json").read_text(encoding="utf-8"),
            (self.stack / "iroh-relay.toml").read_text(encoding="utf-8"),
            (self.stack / "docker-compose.yml").read_text(encoding="utf-8"),
        ]
        for haystack in haystacks:
            self.assertNotIn(TOKEN_A, haystack)
        # Only the 600 .env and the container env (from compose) may hold the token.
        self.assertEqual(self.env_token(), TOKEN_A)
        self.assertIn(f"IROH_RELAY_ACCESS_TOKEN={TOKEN_A}", (self.state / "container.env").read_text(encoding="utf-8"))
        # Deploy kit source itself contains no concrete token and no shell tracing.
        script_text = SCRIPT.read_text(encoding="utf-8")
        self.assertNotIn(TOKEN_A, script_text)
        self.assertNotRegex(script_text, re.compile(r"^\s*set\s+-[a-zA-Z]*x", re.MULTILINE))

    # -- health checks ----------------------------------------------------

    def test_health_is_healthy_after_deploy_and_supports_json(self) -> None:
        self.deploy_ok()
        token = self.env_token()
        proc = self.run_script(*self.health_args())
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertIn("RESULT: HEALTHY", proc.stdout)
        for check in (
            "PASS stack_files",
            "PASS config",
            "PASS env_permissions",
            "PASS env_token",
            "PASS container_state",
            "PASS container_ports",
            "PASS container_token",
            "PASS ports_listening",
            "PASS tls_handshake",
            "PASS tls_certificate",
            "PASS http_ping",
            "PASS relay_endpoint",
            "PASS auth_control",
        ):
            self.assertIn(check, proc.stdout)
        self.assertNotIn(token, proc.stdout + proc.stderr)

        proc_json = self.run_script(*self.health_args("--json"))
        self.assertEqual(proc_json.returncode, 0)
        payload = json.loads(proc_json.stdout)
        self.assertEqual(payload["status"], "healthy")
        self.assertEqual(payload["failed"], 0)
        self.assertGreater(payload["passed"], 10)
        self.assertNotIn(token, proc_json.stdout)

    def test_health_fails_when_container_stopped_even_if_http_returns_200(self) -> None:
        self.deploy_ok()
        self.write_state("container.running", "false")
        self.write_state("container.status", "exited")
        self.write_state("curl_ping_mode", "200")
        self.write_state("curl_relay_mode", "200")
        proc = self.run_script(*self.health_args())
        self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
        self.assertIn("[container_not_running]", proc.stdout)
        self.assertIn("[relay_endpoint_mismatch]", proc.stdout)
        self.assertIn("RESULT: UNHEALTHY", proc.stdout)

    def test_health_fails_on_duplicate_containers(self) -> None:
        self.deploy_ok()
        self.write_state("container_ids", "cid-fake-0001\ncid-fake-0002\n")
        proc = self.run_script(*self.health_args())
        self.assertEqual(proc.returncode, 1)
        self.assertIn("[container_count]", proc.stdout)

    def test_health_fails_on_container_token_mismatch_and_hides_values(self) -> None:
        self.deploy_ok()
        secret_actual = self.env_token()
        (self.state / "container.env").write_text(
            f"IROH_RELAY_ACCESS_TOKEN={TOKEN_B}\n", encoding="utf-8", newline="\n"
        )
        proc = self.run_script(*self.health_args())
        self.assertEqual(proc.returncode, 1)
        self.assertIn("[container_token_mismatch]", proc.stdout)
        self.assertNotIn(secret_actual, proc.stdout + proc.stderr)
        self.assertNotIn(TOKEN_B, proc.stdout + proc.stderr)

    def test_health_fails_on_env_permissions_and_weak_token(self) -> None:
        self.deploy_ok()
        self.write_state("env_mode_override", "644")
        proc = self.run_script(*self.health_args())
        self.assertEqual(proc.returncode, 1)
        self.assertIn("[env_permissions]", proc.stdout)
        self.assertIn("chmod 600", proc.stdout)

        (self.state / "env_mode_override").unlink()
        (self.stack / ".env").write_text("IROH_RELAY_ACCESS_TOKEN=CHANGE_ME_placeholder\n", encoding="utf-8", newline="\n")
        weak = self.run_script(*self.health_args())
        self.assertEqual(weak.returncode, 1)
        self.assertIn("[env_token_invalid]", weak.stdout)
        self.assertNotIn("CHANGE_ME_placeholder", weak.stdout + weak.stderr)

    def test_health_fails_on_missing_listeners_and_container_ports(self) -> None:
        self.deploy_ok()
        self.write_state("tcp_ports", "443\n")
        self.write_state("udp_ports", "")
        proc = self.run_script(*self.health_args())
        self.assertEqual(proc.returncode, 1)
        self.assertIn("[ports_not_listening]", proc.stdout)
        self.assertIn("80/tcp", proc.stdout)
        self.assertIn("7842/udp", proc.stdout)

        self.write_state("tcp_ports", "80 443\n")
        self.write_state("udp_ports", "7842\n")
        self.write_state("container.ports", "{}")
        proc2 = self.run_script(*self.health_args())
        self.assertEqual(proc2.returncode, 1)
        self.assertIn("[container_ports_missing]", proc2.stdout)

    def test_health_fails_on_tls_failures(self) -> None:
        self.deploy_ok()
        self.write_state("tls_sclient_mode", "fail")
        handshake = self.run_script(*self.health_args())
        self.assertEqual(handshake.returncode, 1)
        self.assertIn("[tls_handshake_failed]", handshake.stdout)
        (self.state / "tls_sclient_mode").unlink()

        self.write_state("tls_x509_mode", "expiring")
        expiring = self.run_script(*self.health_args())
        self.assertEqual(expiring.returncode, 1)
        self.assertIn("[tls_certificate_invalid]", expiring.stdout)

        self.write_state("tls_x509_mode", "san_mismatch")
        san = self.run_script(*self.health_args())
        self.assertEqual(san.returncode, 1)
        self.assertIn("[tls_san_mismatch]", san.stdout)

    def test_health_fails_on_config_drift_image_mismatch_and_http_failures(self) -> None:
        self.deploy_ok()
        toml_path = self.stack / "iroh-relay.toml"
        original = toml_path.read_text(encoding="utf-8")
        toml_path.write_text(original.replace(DOMAIN, "evil.aetherdesk.test"), encoding="utf-8", newline="\n")
        drift = self.run_script(*self.health_args())
        self.assertEqual(drift.returncode, 1)
        self.assertIn("[config_invalid]", drift.stdout)
        toml_path.write_text(original, encoding="utf-8", newline="\n")

        self.write_state("container.image", "n0computer/iroh-relay:v0.0.1")
        image = self.run_script(*self.health_args())
        self.assertEqual(image.returncode, 1)
        self.assertIn("[container_image_mismatch]", image.stdout)
        self.write_state("container.image", "n0computer/iroh-relay:v1.6.0")

        self.write_state("curl_relay_mode", "404")
        relay404 = self.run_script(*self.health_args())
        self.assertEqual(relay404.returncode, 1)
        self.assertIn("[relay_endpoint_unavailable]", relay404.stdout)
        self.write_state("curl_relay_mode", "400")

        self.write_state("curl_ping_mode", "down")
        ping_down = self.run_script(*self.health_args())
        self.assertEqual(ping_down.returncode, 1)
        self.assertIn("[http_ping_failed]", ping_down.stdout)

    def test_health_fails_on_missing_stack_and_blocks_invalid_args(self) -> None:
        proc = self.run_script(*self.health_args())
        self.assertEqual(proc.returncode, 1)
        self.assertIn("[stack_incomplete]", proc.stdout)

        invalid = self.run_script("health", "--stack-dir", "relative/path")
        self.assertEqual(invalid.returncode, 2)
        self.assertIn("[invalid_stack_dir]", invalid.stderr)

    def test_deploy_compose_failure_returns_nonzero_and_redacts_token(self) -> None:
        self.write_state("compose_up_fail", "1")
        self.write_state("compose_up_leak", f"leaked {TOKEN_A} in compose error\n")
        proc = self.run_script(
            *self.deploy_args("--token-source", "env:LEAK_TEST_TOKEN"),
            extra_env={"LEAK_TEST_TOKEN": TOKEN_A},
        )
        self.assertEqual(proc.returncode, 1)
        combined = proc.stdout + proc.stderr
        self.assertNotIn(TOKEN_A, combined)
        self.assertIn("[REDACTED]", combined)


if __name__ == "__main__":
    unittest.main()
