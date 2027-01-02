#!/usr/bin/env python3
"""Single-source CLI + SDK capability manifest verifier for AetherDesk.

Usage:
  python -B scripts/verify_capabilities.py --check [--repo-root <path>]

Reads `contracts/capabilities.json` and fails (exit 1) when:
  - the manifest schema is malformed, or a capability has no CLI or SDK entry;
  - a declared CLI command/flag is not registered in `apps/aether-viewer` (or
    `aether-hub`) sources, or is missing from the CLI `--help` text;
  - a declared UniFFI function/method is not exported by
    `crates/aether-mobile-ffi` or missing from the checked-in generated Kotlin
    binding (`apps/android/.../aether_mobile_ffi.kt`);
  - a declared C ABI symbol is not exported by `crates/aether-c-abi` or missing
    from `sdk/c/include/aether_client.h`;
  - a declared JS SDK method/CLI command is missing from `sdk/js/aether-agent-sdk`;
  - a recorded gap is malformed or missing from `docs/SDK_CLI_COVERAGE_REPORT.md`;
  - the coverage report stats disagree with the manifest.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import pathlib
import re
import sys
from typing import Any

DEFAULT_REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
CAPABILITIES_REL = "contracts/capabilities.json"
REPORT_REL = "docs/SDK_CLI_COVERAGE_REPORT.md"
SCHEMA_VERSION = 1

VIEWER_SOURCES = (
    "apps/aether-viewer/src/main.rs",
    "apps/aether-viewer/src/cli_mgmt.rs",
    "apps/aether-viewer/src/tunnel_cli.rs",
    "apps/aether-viewer/src/agent_cli.rs",
    "apps/aether-viewer/src/probe.rs",
)

TUNNEL_ALIASES = {"--version", "-V", "transfers", "transfer", "transfer-cancel"}
AGENT_ALIASES = {
    "ls",
    "refresh",
    "add",
    "rm",
    "remove",
    "call",
    "task",
    "authorise",
    "-h",
    "--help",
    "help",
}


def read_text(path: pathlib.Path) -> str:
    return path.read_text(encoding="utf-8").replace("\r\n", "\n")


def load_sdk_contracts_module():
    script = pathlib.Path(__file__).resolve().with_name("verify_sdk_contracts.py")
    spec = importlib.util.spec_from_file_location("verify_sdk_contracts", script)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load {script}")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def function_body(clean_text: str, fn_name: str) -> str | None:
    m = re.search(rf"(?:pub\s+)?(?:async\s+)?fn\s+{re.escape(fn_name)}\s*\(", clean_text)
    if not m:
        return None
    brace = clean_text.find("{", m.end())
    if brace == -1:
        return None
    depth = 0
    for i in range(brace, len(clean_text)):
        ch = clean_text[i]
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return clean_text[brace + 1 : i]
    return None


def quoted_strings(text: str) -> list[str]:
    return re.findall(r'"((?:\\.|[^"\\])*)"', text)


def collect_viewer_cli(root: pathlib.Path, mod) -> dict[str, Any]:
    texts = {}
    for rel in VIEWER_SOURCES:
        path = root / rel
        texts[rel] = read_text(path) if path.is_file() else ""
    main_rs = texts["apps/aether-viewer/src/main.rs"]
    cli_mgmt = texts["apps/aether-viewer/src/cli_mgmt.rs"]
    tunnel_cli = texts["apps/aether-viewer/src/tunnel_cli.rs"]
    agent_cli = texts["apps/aether-viewer/src/agent_cli.rs"]

    clean_mgmt = mod.strip_rust_comments(cli_mgmt)
    clean_tunnel = mod.strip_rust_comments(tunnel_cli)
    clean_agent = mod.strip_rust_comments(agent_cli)
    clean_main = mod.strip_rust_comments(main_rs)

    def matches_literals(clean: str, fn_name: str) -> set[str]:
        body = function_body(clean, fn_name)
        if body is None:
            return set()
        m = re.search(r"matches!\s*\((.*?)\)\s*\)", body, re.S)
        region = m.group(1) if m else body
        return set(quoted_strings(region))

    tunnel_top = matches_literals(clean_tunnel, "is_tunnel_subcommand")
    mgmt_top = matches_literals(clean_mgmt, "is_mgmt_subcommand")
    agent_top = matches_literals(clean_agent, "is_agent_subcommand")

    tunnel_parse_body = function_body(clean_tunnel, "parse_tunnel_subcommand") or ""
    tunnel_parse_literals = set(quoted_strings(tunnel_parse_body))

    mgmt_dispatch_body = function_body(clean_mgmt, "run_mgmt_subcommand") or ""
    mgmt_handlers = dict(
        re.findall(r'"([^"]+)"\s*=>\s*(run_[A-Za-z0-9_]+)', mgmt_dispatch_body)
    )

    agent_body = function_body(clean_agent, "run_agent_subcommand") or ""
    agent_subs: set[str] = set()
    for pattern in re.findall(r'((?:"[^"]+"\s*\|?\s*)+)=>\s*', agent_body):
        agent_subs.update(quoted_strings(pattern))

    help_block = ""
    m = re.search(r'"--help"\s*\|\s*"-h"\s*=>\s*\{(.*?)std::process::exit\(0\)', main_rs, re.S)
    if m:
        help_block = m.group(1)
    help_lines = [
        line for line in help_block.replace("\\n", "\n").splitlines() if "aether-viewer" in line
    ]

    return {
        "tunnel_top": tunnel_top,
        "mgmt_top": mgmt_top,
        "agent_top": agent_top,
        "tunnel_parse_literals": tunnel_parse_literals,
        "mgmt_handlers": mgmt_handlers,
        "mgmt_dispatch_literals": set(quoted_strings(mgmt_dispatch_body)),
        "agent_subs": agent_subs,
        "help_lines": help_lines,
        "cli_mgmt_clean": clean_mgmt,
        "all_cli_source": "\n".join(texts.values()),
        "main_clean": clean_main,
    }


def collect_js_cli(root: pathlib.Path) -> dict[str, set[str]]:
    cli_path = root / "sdk/js/aether-agent-sdk/src/cli.ts"
    cli_text = read_text(cli_path) if cli_path.is_file() else ""
    cases: set[str] = set()
    cases.update(re.findall(r'case\s+"([^"]+)"\s*:', cli_text))
    help_m = re.search(r"function printHelp\(\): void \{\s*console\.log\(`(.*?)`\);", cli_text, re.S)
    help_text = help_m.group(1) if help_m else ""
    help_lines = [line for line in help_text.splitlines() if "aether-hub" in line]
    return {"cases": cases, "help_lines": help_lines}


def collect_js_client(root: pathlib.Path) -> set[str]:
    client_path = root / "sdk/js/aether-agent-sdk/src/client.ts"
    text = read_text(client_path) if client_path.is_file() else ""
    m = re.search(r"export class AetherAgentHubClient\s*\{", text)
    if not m:
        return set()
    depth = 0
    end = len(text)
    for i in range(m.end() - 1, len(text)):
        ch = text[i]
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                end = i
                break
    body = text[m.end() : end]
    return set(
        re.findall(
            r"^\s{2}(?:public\s+|private\s+|protected\s+)?(?:static\s+)?(?:async\s+)?(?:\*\s*)?([A-Za-z_][A-Za-z0-9_]*)\s*\(",
            body,
            re.M,
        )
    )


def tokens_in_help_line(tokens: list[str], lines: list[str]) -> bool:
    for line in lines:
        pos = 0
        matched = True
        for token in tokens:
            m = re.search(rf"(?<![\w-]){re.escape(token)}(?![\w-])", line[pos:])
            if not m:
                matched = False
                break
            pos += m.end()
        if matched:
            return True
    return False


def validate_schema(manifest: Any, errors: list[str]) -> list[dict[str, Any]]:
    if not isinstance(manifest, dict):
        errors.append("manifest root must be an object")
        return []
    if manifest.get("schemaVersion") != SCHEMA_VERSION:
        errors.append(f"schemaVersion must be {SCHEMA_VERSION}")
    capabilities = manifest.get("capabilities")
    gaps = manifest.get("gaps")
    if not isinstance(capabilities, list) or not capabilities:
        errors.append("capabilities must be a non-empty list")
        return []
    if not isinstance(gaps, list):
        errors.append("gaps must be a list")
        gaps = []

    seen_ids: set[str] = set()
    seen_gap_ids: set[str] = set()
    for idx, cap in enumerate(capabilities):
        label = f"capabilities[{idx}]"
        if not isinstance(cap, dict):
            errors.append(f"{label}: must be an object")
            continue
        cap_id = cap.get("id")
        if not isinstance(cap_id, str) or not re.fullmatch(r"[a-z0-9][a-z0-9-]*", cap_id):
            errors.append(f"{label}: invalid id {cap_id!r}")
            continue
        label = f"capability '{cap_id}'"
        if cap_id in seen_ids:
            errors.append(f"{label}: duplicate id")
        seen_ids.add(cap_id)
        for field in ("title", "summary"):
            if not isinstance(cap.get(field), str) or not cap[field].strip():
                errors.append(f"{label}: missing {field}")
        cli = cap.get("cli")
        sdk = cap.get("sdk")
        if not isinstance(cli, list) or not cli:
            errors.append(f"{label}: must declare at least one CLI entry")
        if not isinstance(sdk, list) or not sdk:
            errors.append(f"{label}: must declare at least one SDK entry")

    for idx, gap in enumerate(gaps):
        label = f"gaps[{idx}]"
        if not isinstance(gap, dict):
            errors.append(f"{label}: must be an object")
            continue
        gap_id = gap.get("id")
        if not isinstance(gap_id, str) or not gap_id.strip():
            errors.append(f"{label}: missing id")
        elif gap_id in seen_gap_ids:
            errors.append(f"{label}: duplicate id {gap_id}")
        else:
            seen_gap_ids.add(gap_id)
        cap = gap.get("capability")
        if cap not in seen_ids:
            errors.append(f"{label}: unknown capability {cap!r}")
        if gap.get("status") != "recorded":
            errors.append(f"{label}: status must be 'recorded'")
        for field in ("surface", "summary"):
            if not isinstance(gap.get(field), str) or not gap[field].strip():
                errors.append(f"{label}: missing {field}")
    return capabilities


def verify_cli_entry(
    entry: Any,
    label: str,
    viewer: dict[str, Any],
    js_cli: dict[str, set[str]],
    errors: list[str],
) -> None:
    if not isinstance(entry, dict):
        errors.append(f"{label}: CLI entry must be an object")
        return
    command = entry.get("command")
    if not isinstance(command, str) or not command.strip():
        errors.append(f"{label}: missing command")
        return
    tokens = command.split()
    binary = tokens[0]
    if binary == "aether-viewer":
        if len(tokens) < 2:
            errors.append(f"{label}: {command!r} needs a subcommand")
            return
        cmd = tokens[1]
        if cmd == "agent":
            if cmd not in viewer["agent_top"]:
                errors.append(f"{label}: 'agent' is not dispatched in is_agent_subcommand")
                return
            if len(tokens) < 3:
                errors.append(f"{label}: {command!r} needs an agent subcommand")
                return
            if tokens[2] not in viewer["agent_subs"]:
                errors.append(f"{label}: agent subcommand {tokens[2]!r} is not handled")
        elif cmd in viewer["tunnel_top"]:
            if tokens[2:] and tokens[2] not in quoted_strings(
                function_body(viewer.get("tunnel_clean", ""), "parse_tunnel_subcommand") or ""
            ):
                errors.append(f"{label}: tunnel subcommand token {tokens[2]!r} not found")
            if cmd not in viewer["tunnel_parse_literals"]:
                errors.append(f"{label}: tunnel subcommand {cmd!r} is not parsed in parse_tunnel_subcommand")
        elif cmd in viewer["mgmt_top"]:
            handler = viewer["mgmt_handlers"].get(cmd)
            if not handler:
                if cmd not in viewer["mgmt_dispatch_literals"]:
                    errors.append(f"{label}: mgmt subcommand {cmd!r} has no dispatch arm")
                elif tokens[2:]:
                    errors.append(f"{label}: mgmt subcommand {cmd!r} has no named handler for sub-actions")
            elif tokens[2:]:
                handler_body = function_body(viewer["cli_mgmt_clean"], handler) or ""
                for token in tokens[2:]:
                    if token not in quoted_strings(handler_body):
                        errors.append(f"{label}: mgmt action {token!r} not found in {handler}")
        else:
            errors.append(f"{label}: command {cmd!r} is not registered by the CLI")
        if not tokens_in_help_line(tokens, viewer["help_lines"]):
            errors.append(f"{label}: {command!r} is missing from `aether-viewer --help`")
        for flag in entry.get("flags", []):
            if not isinstance(flag, str) or not flag.startswith("--"):
                errors.append(f"{label}: invalid flag {flag!r}")
            elif f'"{flag}"' not in viewer["all_cli_source"]:
                errors.append(f"{label}: flag {flag!r} not parsed by CLI sources")
    elif binary == "aether-hub":
        if len(tokens) < 2:
            errors.append(f"{label}: {command!r} needs a subcommand")
            return
        cmd = tokens[1]
        if cmd not in js_cli["cases"]:
            errors.append(f"{label}: aether-hub subcommand {cmd!r} not handled in cli.ts")
        if not tokens_in_help_line(tokens, js_cli["help_lines"]):
            errors.append(f"{label}: {command!r} is missing from aether-hub --help")
    else:
        errors.append(f"{label}: unknown CLI binary {binary!r}")


def verify_sdk_entry(
    entry: Any,
    label: str,
    sdk: dict[str, Any],
    errors: list[str],
) -> None:
    if not isinstance(entry, dict):
        errors.append(f"{label}: SDK entry must be an object")
        return
    surface = entry.get("surface")
    symbol = entry.get("symbol")
    if not isinstance(symbol, str) or not symbol:
        errors.append(f"{label}: missing symbol")
        return
    if surface == "uniffi":
        kind = entry.get("kind")
        if kind == "function":
            if symbol not in sdk["uniffi_functions"]:
                errors.append(f"{label}: UniFFI function {symbol!r} is not exported")
            needle = f"uniffi_aether_mobile_ffi_fn_func_{symbol}"
            if needle not in sdk["kotlin_binding"]:
                errors.append(f"{label}: generated Kotlin binding missing {needle}")
        elif kind == "method":
            obj = entry.get("object")
            methods = sdk["uniffi_object_methods"].get(obj, [])
            if symbol not in methods:
                errors.append(f"{label}: UniFFI method {obj}.{symbol} is not exported")
            needle = f"uniffi_aether_mobile_ffi_fn_method_{str(obj).lower()}_{symbol}"
            if needle not in sdk["kotlin_binding"]:
                errors.append(f"{label}: generated Kotlin binding missing {needle}")
        else:
            errors.append(f"{label}: unknown UniFFI kind {kind!r}")
    elif surface == "c_abi":
        if symbol not in sdk["c_abi_symbols"]:
            errors.append(f"{label}: C ABI symbol {symbol!r} is not exported")
        if symbol not in sdk["c_header_symbols"]:
            errors.append(f"{label}: C header aether_client.h missing declaration for {symbol!r}")
    elif surface == "js_method":
        if symbol not in sdk["js_methods"]:
            errors.append(f"{label}: JS SDK method {symbol!r} missing from AetherAgentHubClient")
    elif surface == "js_cli":
        if symbol not in sdk["js_cli_cases"]:
            errors.append(f"{label}: JS CLI subcommand {symbol!r} missing from cli.ts")
    else:
        errors.append(f"{label}: unknown SDK surface {surface!r}")


def verify_report(
    root: pathlib.Path,
    capabilities: list[dict[str, Any]],
    gaps: list[dict[str, Any]],
    errors: list[str],
) -> None:
    report_path = root / REPORT_REL
    if not report_path.is_file():
        errors.append(f"missing coverage report: {REPORT_REL}")
        return
    report = read_text(report_path)
    total = len(capabilities)
    cli_covered = sum(1 for c in capabilities if isinstance(c.get("cli"), list) and c["cli"])
    sdk_covered = sum(1 for c in capabilities if isinstance(c.get("sdk"), list) and c["sdk"])
    for needle in (
        f"能力总数：{total}",
        f"CLI 覆盖：{cli_covered} / {total}",
        f"SDK 覆盖：{sdk_covered} / {total}",
        f"已记录缺口：{len(gaps)}",
    ):
        if needle not in report:
            errors.append(f"{REPORT_REL}: missing coverage stat {needle!r}")
    for gap in gaps:
        gap_id = gap.get("id") if isinstance(gap, dict) else None
        if isinstance(gap_id, str) and gap_id not in report:
            errors.append(f"{REPORT_REL}: missing gap id {gap_id!r}")


def check_canonical_help(viewer: dict[str, Any], errors: list[str]) -> None:
    canonical_tunnel = sorted(viewer["tunnel_top"] - TUNNEL_ALIASES)
    for cmd in canonical_tunnel:
        if not tokens_in_help_line(["aether-viewer", cmd], viewer["help_lines"]):
            errors.append(f"CLI --help missing canonical tunnel command {cmd!r}")
    for cmd in sorted(viewer["mgmt_top"]):
        if not tokens_in_help_line(["aether-viewer", cmd], viewer["help_lines"]):
            errors.append(f"CLI --help missing canonical management command {cmd!r}")
    canonical_agent = sorted(viewer["agent_subs"] - AGENT_ALIASES)
    for sub in canonical_agent:
        if not tokens_in_help_line(["aether-viewer", "agent", sub], viewer["help_lines"]):
            errors.append(f"CLI --help missing canonical agent subcommand {sub!r}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Verify manifest against sources (default)")
    parser.add_argument("--repo-root", type=pathlib.Path, default=DEFAULT_REPO_ROOT)
    args = parser.parse_args()

    root = args.repo_root.resolve()
    errors: list[str] = []
    try:
        manifest_path = root / CAPABILITIES_REL
        if not manifest_path.is_file():
            print(f"FAIL [verify-capabilities] missing manifest: {CAPABILITIES_REL}", file=sys.stderr)
            return 1
        manifest = json.loads(read_text(manifest_path))
    except (OSError, json.JSONDecodeError) as exc:
        print(f"FAIL [verify-capabilities] cannot read manifest: {exc}", file=sys.stderr)
        return 1

    capabilities = validate_schema(manifest, errors)
    try:
        mod = load_sdk_contracts_module()
    except Exception as exc:  # noqa: BLE001 - fail closed with explicit message
        print(f"FAIL [verify-capabilities] cannot load verify_sdk_contracts.py: {exc}", file=sys.stderr)
        return 1

    try:
        viewer = collect_viewer_cli(root, mod)
        viewer["tunnel_clean"] = mod.strip_rust_comments(
            read_text(root / "apps/aether-viewer/src/tunnel_cli.rs")
            if (root / "apps/aether-viewer/src/tunnel_cli.rs").is_file()
            else ""
        )
        js_cli = collect_js_cli(root)
        js_methods = collect_js_client(root)

        ffi_errors: list[str] = []
        mobile_ffi = mod.extract_mobile_ffi(root, ffi_errors)
        c_abi = mod.extract_c_abi(root, ffi_errors)
        errors.extend(ffi_errors)

        header_path = root / "sdk/c/include/aether_client.h"
        header = mod.strip_rust_comments(read_text(header_path)) if header_path.is_file() else ""
        c_header_symbols = set(re.findall(r"\b(aether_[a-z0-9_]+)\s*\(", header))

        kotlin_path = (
            root
            / "apps/android/aether-client-sdk/src/main/java/com/aetherdesk/ffi/aether_mobile_ffi.kt"
        )
        kotlin_binding = read_text(kotlin_path) if kotlin_path.is_file() else ""
        if not kotlin_binding:
            errors.append("missing generated Kotlin binding aether_mobile_ffi.kt")

        sdk = {
            "uniffi_functions": set(mobile_ffi["functions"]),
            "uniffi_object_methods": mobile_ffi["object_methods"],
            "c_abi_symbols": set(c_abi["symbols"]),
            "c_header_symbols": c_header_symbols,
            "kotlin_binding": kotlin_binding,
            "js_methods": js_methods,
            "js_cli_cases": js_cli["cases"],
        }
    except Exception as exc:  # noqa: BLE001 - fail closed on extraction errors
        print(f"FAIL [verify-capabilities] extraction error: {exc}", file=sys.stderr)
        return 1

    check_canonical_help(viewer, errors)

    cli_entry_count = 0
    sdk_entry_count = 0
    for cap in capabilities:
        if not isinstance(cap, dict):
            continue
        cap_id = cap.get("id", "<unknown>")
        cli = cap.get("cli") if isinstance(cap.get("cli"), list) else []
        sdk_entries = cap.get("sdk") if isinstance(cap.get("sdk"), list) else []
        for idx, entry in enumerate(cli):
            cli_entry_count += 1
            verify_cli_entry(entry, f"{cap_id}.cli[{idx}]", viewer, js_cli, errors)
        for idx, entry in enumerate(sdk_entries):
            sdk_entry_count += 1
            verify_sdk_entry(entry, f"{cap_id}.sdk[{idx}]", sdk, errors)

    gaps = manifest.get("gaps") if isinstance(manifest.get("gaps"), list) else []
    verify_report(root, capabilities, gaps, errors)

    if errors:
        print(f"FAIL [verify-capabilities] {len(errors)} violation(s):", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1

    total = len(capabilities)
    cli_cov = sum(1 for c in capabilities if isinstance(c.get("cli"), list) and c["cli"])
    sdk_cov = sum(1 for c in capabilities if isinstance(c.get("sdk"), list) and c["sdk"])
    print(
        f"PASS [verify-capabilities] capabilities={total} "
        f"cli={cli_cov}/{total} sdk={sdk_cov}/{total} "
        f"cli_entries={cli_entry_count} sdk_entries={sdk_entry_count} gaps={len(gaps)}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
