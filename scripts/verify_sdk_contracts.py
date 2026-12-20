#!/usr/bin/env python3
"""SDK, FFI, C ABI, and wire protocol contract snapshot verifier for AetherDesk.

Usage:
  python -B scripts/verify_sdk_contracts.py --check [--repo-root <path>] [--snapshot <path>]
  python -B scripts/verify_sdk_contracts.py --write [--repo-root <path>] [--snapshot <path>]

Extracts and validates:
  1. Version consistency across monorepo manifests, Rust workspace, Android/Python/Linux/JS SDKs.
  2. Wire protocol ALPN identifiers, version constants, framing limits, discriminants,
     feature bits, ControlMessage order/wire_kind_id mapping, and TunnelStreamKind tags
     (plus non-collision check against HITL T+0 reserved tags 0x1B..=0x1D).
  3. Android SDK (`apps/android/aether-client-sdk`) public Kotlin API surface and strict
     zero-`androidx.compose.*` dependency constraint.
  4. `crates/aether-mobile-ffi` UniFFI exported records, errors, objects, callback interfaces,
     top-level functions, and object methods.
  5. `crates/aether-c-abi` exported C99 ABI function symbols.
"""

from __future__ import annotations

import argparse
import json
import pathlib
import re
import sys
import tomllib
from typing import Any

DEFAULT_REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
DEFAULT_SNAPSHOT_REL = "contracts/sdk-contract-snapshot.json"
SNAPSHOT_SCHEMA_VERSION = 1

# HITL T+0 tentative reservations (NOT implemented in source yet; see docs/HITL_CONTRACT_T0.md).
PLANNED_RESERVATIONS: dict[str, Any] = {
    "status": "planned_not_implemented",
    "source_doc": "docs/HITL_CONTRACT_T0.md",
    "note": (
        "HITL T+0 frozen contract items planned for T+1. "
        "Their presence here does NOT claim they exist in current Rust/Kotlin/Spatial code."
    ),
    "tunnel_stream_kinds": {
        "0x1B": "ApprovalRequest",
        "0x1C": "ApprovalDecision",
        "0x1D": "ApprovalStatus/Event",
    },
    "canonical_jsonrpc_error_codes": {
        "-32005": "ApprovalRequired",
        "-32006": "ApprovalDenied",
        "-32007": "ApprovalExpired",
        "-32008": "AuditSinkUnavailable",
        "-32009": "RequestCanceledOrTimedOut",
        "-32010": "UpstreamOrCallbackError",
        "-32011": "ApprovalBypassRejected",
    },
    "pending_ffi_items": [
        "MobileAgentHostCallback::on_agent_rpc_v2",
        "agent_hub_ffi.rs auto_approve=false default",
        "agent_hub_ffi.rs audit_logger injection (T2/T3 fail-closed)",
        "crates/aether-core/src/agent_hub/approval.rs",
    ],
}


def read_text(path: pathlib.Path) -> str:
    return path.read_text(encoding="utf-8").replace("\r\n", "\n")


def normalize_ws(text: str) -> str:
    return re.sub(r"\s+", " ", text).strip()


def find_matching_brace(text: str, open_idx: int) -> int:
    depth = 0
    in_line_comment = False
    in_block_comment = False
    in_string = False
    escape = False
    i = open_idx
    n = len(text)
    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""
        if in_line_comment:
            if ch == "\n":
                in_line_comment = False
        elif in_block_comment:
            if ch == "*" and nxt == "/":
                in_block_comment = False
                i += 1
        elif in_string:
            if escape:
                escape = False
            elif ch == "\\":
                escape = True
            elif ch == '"':
                in_string = False
        else:
            if ch == "/" and nxt == "/":
                in_line_comment = True
                i += 1
            elif ch == "/" and nxt == "*":
                in_block_comment = True
                i += 1
            elif ch == '"':
                in_string = True
            elif ch == "{":
                depth += 1
            elif ch == "}":
                depth -= 1
                if depth == 0:
                    return i
        i += 1
    raise ValueError(f"Unmatched brace starting at index {open_idx}")


def strip_rust_comments(text: str) -> str:
    out: list[str] = []
    i = 0
    n = len(text)
    in_string = False
    escape = False
    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""
        if in_string:
            out.append(ch)
            if escape:
                escape = False
            elif ch == "\\":
                escape = True
            elif ch == '"':
                in_string = False
            i += 1
            continue
        if ch == "/" and nxt == "/":
            while i < n and text[i] != "\n":
                i += 1
            continue
        if ch == "/" and nxt == "*":
            i += 2
            while i < n - 1 and not (text[i] == "*" and text[i + 1] == "/"):
                if text[i] == "\n":
                    out.append("\n")
                i += 1
            i += 2
            continue
        if ch == '"':
            in_string = True
        out.append(ch)
        i += 1
    return "".join(out)


def must_match(pattern: str, text: str, label: str, flags: int = 0) -> re.Match[str]:
    m = re.search(pattern, text, flags)
    if not m:
        raise ValueError(f"Could not extract {label}")
    return m


def extract_versions(root: pathlib.Path, errors: list[str]) -> dict[str, Any]:
    versions: dict[str, str] = {}

    def load_json_version(rel: str) -> None:
        p = root / rel
        if not p.is_file():
            errors.append(f"missing version manifest: {rel}")
            return
        data = json.loads(read_text(p))
        ver = data.get("version")
        if not isinstance(ver, str) or not ver:
            errors.append(f"invalid version field in {rel}")
            return
        versions[rel] = ver

    load_json_version("package.json")
    for pkg in ("contracts", "core", "tokens", "ui-shared"):
        load_json_version(f"packages/{pkg}/package.json")
    load_json_version("sdk/js/aether-agent-sdk/package.json")

    js_lock_path = root / "sdk/js/aether-agent-sdk/package-lock.json"
    if js_lock_path.is_file():
        lock_data = json.loads(read_text(js_lock_path))
        top_ver = lock_data.get("version")
        pkg_ver = lock_data.get("packages", {}).get("", {}).get("version")
        if isinstance(top_ver, str) and top_ver:
            versions["sdk/js/aether-agent-sdk/package-lock.json"] = top_ver
        else:
            errors.append("missing version field in sdk/js/aether-agent-sdk/package-lock.json")
        if isinstance(pkg_ver, str) and pkg_ver:
            versions["sdk/js/aether-agent-sdk/package-lock.json#packages."] = pkg_ver
        else:
            errors.append("missing packages[''].version in sdk/js/aether-agent-sdk/package-lock.json")
    else:
        errors.append("missing sdk/js/aether-agent-sdk/package-lock.json")

    js_mcp_path = root / "sdk/js/aether-agent-sdk/src/mcp.ts"
    if js_mcp_path.is_file():
        m = re.search(r'export\s+const\s+SDK_VERSION\s*=\s*"([^"]+)"', read_text(js_mcp_path))
        if m:
            versions["sdk/js/aether-agent-sdk/src/mcp.ts"] = m.group(1)
        else:
            errors.append("missing SDK_VERSION in sdk/js/aether-agent-sdk/src/mcp.ts")
    else:
        errors.append("missing sdk/js/aether-agent-sdk/src/mcp.ts")

    sdk_summary_path = root / "docs/SDK_CONTRACT_SUMMARY.md"
    if sdk_summary_path.is_file():
        m = re.search(r"^# .*?（(\d+\.\d+\.\d+)）", read_text(sdk_summary_path), re.MULTILINE)
        if m:
            versions["docs/SDK_CONTRACT_SUMMARY.md"] = m.group(1)
        else:
            errors.append("missing current version heading in docs/SDK_CONTRACT_SUMMARY.md")
    else:
        errors.append("missing docs/SDK_CONTRACT_SUMMARY.md")

    cargo_path = root / "Cargo.toml"
    if cargo_path.is_file():
        cargo = tomllib.loads(read_text(cargo_path))
        ver = cargo.get("workspace", {}).get("package", {}).get("version")
        if isinstance(ver, str) and ver:
            versions["Cargo.toml"] = ver
        else:
            errors.append("missing [workspace.package].version in Cargo.toml")
    else:
        errors.append("missing Cargo.toml")

    py_path = root / "sdk/python/aether-client/pyproject.toml"
    if py_path.is_file():
        py_data = tomllib.loads(read_text(py_path))
        ver = py_data.get("project", {}).get("version")
        if isinstance(ver, str) and ver:
            versions["sdk/python/aether-client/pyproject.toml"] = ver
        else:
            errors.append("missing [project].version in sdk/python/aether-client/pyproject.toml")
    else:
        errors.append("missing sdk/python/aether-client/pyproject.toml")

    pc_path = root / "sdk/linux/aether-client.pc.in"
    if pc_path.is_file():
        m = re.search(r"^Version:\s*(\S+)", read_text(pc_path), re.MULTILINE)
        if m:
            versions["sdk/linux/aether-client.pc.in"] = m.group(1)
        else:
            errors.append("missing Version: in sdk/linux/aether-client.pc.in")
    else:
        errors.append("missing sdk/linux/aether-client.pc.in")

    android_app_gradle = root / "apps/android/app/build.gradle.kts"
    if android_app_gradle.is_file():
        m = re.search(r'versionName\s*=\s*"([^"]+)"', read_text(android_app_gradle))
        if m:
            versions["apps/android/app/build.gradle.kts"] = m.group(1)
        else:
            errors.append("missing versionName in apps/android/app/build.gradle.kts")
    else:
        errors.append("missing apps/android/app/build.gradle.kts")

    android_sdk_meta: dict[str, Any] = {}
    sdk_gradle = root / "apps/android/aether-client-sdk/build.gradle.kts"
    if sdk_gradle.is_file():
        text = read_text(sdk_gradle)
        for key, pat in (
            ("group", r'val\s+sdkGroup\s*=\s*"([^"]+)"'),
            ("artifact", r'val\s+sdkArtifactId\s*=\s*"([^"]+)"'),
            ("version", r'val\s+sdkVersion\s*=\s*"([^"]+)"'),
            ("jvmTarget", r'jvmTarget\s*=\s*"([^"]+)"'),
        ):
            m = re.search(pat, text)
            if m:
                android_sdk_meta[key] = m.group(1)
            else:
                errors.append(f"missing {key} in apps/android/aether-client-sdk/build.gradle.kts")
        for key, pat in (
            ("compileSdk", r"compileSdk\s*=\s*(\d+)"),
            ("minSdk", r"minSdk\s*=\s*(\d+)"),
        ):
            m = re.search(pat, text)
            if m:
                android_sdk_meta[key] = int(m.group(1))
            else:
                errors.append(f"missing {key} in apps/android/aether-client-sdk/build.gradle.kts")
        m_abi = re.search(r'abiFilters\s*\+=\s*listOf\(([^)]+)\)', text)
        if m_abi:
            android_sdk_meta["abiFilters"] = re.findall(r'"([^"]+)"', m_abi.group(1))
        if "version" in android_sdk_meta:
            versions["apps/android/aether-client-sdk/build.gradle.kts"] = android_sdk_meta["version"]
    else:
        errors.append("missing apps/android/aether-client-sdk/build.gradle.kts")

    unique_versions = sorted(set(versions.values()))
    if len(unique_versions) > 1:
        detail = ", ".join(f"{k}={v}" for k, v in sorted(versions.items()))
        errors.append(f"version mismatch across repo manifests ({unique_versions}): {detail}")

    return {
        "canonical": unique_versions[0] if len(unique_versions) == 1 else "",
        "sources": dict(sorted(versions.items())),
        "android_maven": android_sdk_meta,
    }


def extract_enum_byte_tags(text: str, enum_name: str) -> dict[str, str]:
    clean = strip_rust_comments(text)
    m = must_match(rf"pub\s+enum\s+{re.escape(enum_name)}\s*\{{", clean, f"enum {enum_name}")
    open_idx = m.end() - 1
    close_idx = find_matching_brace(clean, open_idx)
    body = clean[open_idx + 1 : close_idx]
    out: dict[str, str] = {}
    for line in body.splitlines():
        vm = re.match(r"\s*([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(0x[0-9A-Fa-f]+|\d+)\s*,?\s*$", line)
        if vm:
            val = int(vm.group(2), 0)
            out[vm.group(1)] = f"0x{val:02X}"
    return out


def extract_control_message_variants(text: str) -> list[str]:
    clean = strip_rust_comments(text)
    m = must_match(r"pub\s+enum\s+ControlMessage\s*\{", clean, "enum ControlMessage")
    open_idx = m.end() - 1
    close_idx = find_matching_brace(clean, open_idx)
    body = clean[open_idx + 1 : close_idx]
    variants: list[str] = []
    depth = 0
    for line in body.splitlines():
        stripped = line.strip()
        if depth == 0 and stripped:
            vm = re.match(r"^([A-Z][A-Za-z0-9_]*)\s*(?:\{|\(|,|$)", stripped)
            if vm:
                variants.append(vm.group(1))
        depth += stripped.count("{") - stripped.count("}")
        depth += stripped.count("(") - stripped.count(")")
    return variants


def extract_wire_kind_ids(text: str) -> dict[str, int]:
    clean = strip_rust_comments(text)
    m = must_match(r"pub\s+const\s+fn\s+wire_kind_id\s*\(&self\)\s*->\s*u16\s*\{", clean, "wire_kind_id")
    open_idx = m.end() - 1
    close_idx = find_matching_brace(clean, open_idx)
    body = clean[open_idx + 1 : close_idx]
    mapping: dict[str, int] = {}
    for vm in re.finditer(r"Self::([A-Z][A-Za-z0-9_]*)\s*(?:\{[^}]*\}|\([^)]*\))?\s*=>\s*(\d+)\s*,", body):
        mapping[vm.group(1)] = int(vm.group(2))
    return mapping


def extract_protocol(root: pathlib.Path, errors: list[str]) -> dict[str, Any]:
    lib_rs = read_text(root / "crates/aether-protocol/src/lib.rs")
    wire_rs = read_text(root / "crates/aether-protocol/src/wire.rs")
    control_rs = read_text(root / "crates/aether-protocol/src/control.rs")
    tunnel_rs = read_text(root / "crates/aether-protocol/src/tunnel.rs")

    alpn: dict[str, str] = {}
    for name in ("ALPN_AETHER_V1", "ALPN_AETHER_V2", "ALPN_AETHER_TUNNEL_V1"):
        m = re.search(rf'pub\s+const\s+{name}\s*:\s*&\[u8\]\s*=\s*b"([^"]+)"\s*;', lib_rs)
        if m:
            alpn[name] = m.group(1)
        else:
            errors.append(f"missing protocol constant {name} in crates/aether-protocol/src/lib.rs")

    proto_versions: dict[str, int | str] = {}
    for name in ("PROTOCOL_VERSION_MIN", "PROTOCOL_VERSION_MAX", "PROTOCOL_VERSION", "PROTOCOL_VERSION_V1"):
        m = re.search(rf"pub\s+const\s+{name}\s*:\s*u16\s*=\s*([^;]+);", lib_rs)
        if m:
            raw = m.group(1).strip()
            if raw.isdigit():
                proto_versions[name] = int(raw)
            elif raw in proto_versions:
                proto_versions[name] = proto_versions[raw]
            else:
                proto_versions[name] = raw
        else:
            errors.append(f"missing protocol constant {name} in crates/aether-protocol/src/lib.rs")

    wire_consts: dict[str, str] = {}
    for name in (
        "WIRE_MAGIC",
        "CONTROL_ENVELOPE_MAGIC",
        "ENVELOPE_FLAG_CRITICAL",
        "CONTROL_ENVELOPE_HEADER_LEN",
        "DATAGRAM_HEADER_LEN",
        "MAX_CONTROL_FRAME_BYTES",
        "MAX_MEDIA_STREAM_FRAME_BYTES",
    ):
        m = re.search(rf"pub\s+const\s+{name}\s*:\s*[^=]+=\s*([^;]+);", wire_rs)
        if m:
            wire_consts[name] = normalize_ws(m.group(1))
        else:
            errors.append(f"missing wire constant {name} in crates/aether-protocol/src/wire.rs")

    feature_flags: dict[str, str] = {}
    fm = re.search(r"pub\s+mod\s+features\s*\{", control_rs)
    if fm:
        f_open = fm.end() - 1
        f_close = find_matching_brace(control_rs, f_open)
        f_body = control_rs[f_open + 1 : f_close]
        for km in re.finditer(r"pub\s+const\s+([A-Z0-9_]+)\s*:\s*u64\s*=\s*(1\s*<<\s*\d+)\s*;", f_body):
            feature_flags[km.group(1)] = normalize_ws(km.group(2))
    else:
        errors.append("missing pub mod features in crates/aether-protocol/src/control.rs")

    datagram_kinds = extract_enum_byte_tags(wire_rs, "DatagramKind")
    stream_kinds = extract_enum_byte_tags(wire_rs, "StreamKind")
    control_variants = extract_control_message_variants(control_rs)
    wire_kind_ids = extract_wire_kind_ids(control_rs)
    tunnel_stream_kinds = extract_enum_byte_tags(tunnel_rs, "TunnelStreamKind")

    # Guard reserved HITL T+0 TunnelStreamKind tags against accidental collision.
    reserved_tags = PLANNED_RESERVATIONS["tunnel_stream_kinds"]
    for variant, tag in tunnel_stream_kinds.items():
        if tag in reserved_tags:
            allowed_prefixes = reserved_tags[tag].split("/")
            base = allowed_prefixes[0]
            if not any(
                variant.startswith(p if idx == 0 else (base[:-6] + p if base.endswith("Status") else p))
                for idx, p in enumerate(allowed_prefixes)
            ):
                errors.append(
                    f"TunnelStreamKind collision: implemented {variant}={tag} conflicts with "
                    f"HITL T+0 reserved tag {tag} ({reserved_tags[tag]})"
                )

    return {
        "alpn": alpn,
        "versions": proto_versions,
        "wire_constants": wire_consts,
        "datagram_kinds": datagram_kinds,
        "stream_kinds": stream_kinds,
        "feature_flags": feature_flags,
        "control_message_variants_ordered": control_variants,
        "control_message_wire_kind_ids": wire_kind_ids,
        "tunnel_stream_kinds": tunnel_stream_kinds,
    }


def find_matching_paren(text: str, open_idx: int) -> int:
    depth = 0
    for i in range(open_idx, len(text)):
        if text[i] == "(":
            depth += 1
        elif text[i] == ")":
            depth -= 1
            if depth == 0:
                return i
    return -1


def count_top_level_params(params_text: str) -> int:
    cleaned = params_text.strip()
    if not cleaned:
        return 0
    count = 1
    angle = paren = brace = bracket = 0
    for ch in cleaned:
        if ch == "<":
            angle += 1
        elif ch == ">" and angle > 0:
            angle -= 1
        elif ch == "(":
            paren += 1
        elif ch == ")" and paren > 0:
            paren -= 1
        elif ch == "{":
            brace += 1
        elif ch == "}" and brace > 0:
            brace -= 1
        elif ch == "[":
            bracket += 1
        elif ch == "]" and bracket > 0:
            bracket -= 1
        elif ch == "," and angle == paren == brace == bracket == 0:
            count += 1
    # Ignore trailing comma before closing paren.
    if cleaned.endswith(","):
        count -= 1
    return count


def strip_c_like_comments(text: str) -> str:
    return strip_rust_comments(text)


def extract_android_sdk(root: pathlib.Path, errors: list[str]) -> dict[str, Any]:
    sdk_root = root / "apps/android/aether-client-sdk"
    gradle_text = read_text(sdk_root / "build.gradle.kts")
    gradle_code = strip_c_like_comments(gradle_text)
    if "androidx.compose." in gradle_code:
        errors.append(
            "forbidden androidx.compose.* dependency found in apps/android/aether-client-sdk/build.gradle.kts"
        )

    kt_dirs = [
        sdk_root / "src/main/java/com/aetherdesk/sdk",
        sdk_root / "src/main/java/com/aetherdesk/video",
    ]
    files_api: dict[str, Any] = {}

    for d in kt_dirs:
        if not d.is_dir():
            errors.append(f"missing Android SDK source directory: {d.relative_to(root).as_posix()}")
            continue
        for kt_path in sorted(d.glob("*.kt")):
            rel = kt_path.relative_to(root).as_posix()
            text = read_text(kt_path)
            if "androidx.compose." in strip_c_like_comments(text):
                errors.append(f"forbidden androidx.compose.* reference found in {rel}")

            declarations: list[dict[str, Any]] = []
            # Scan top-level public classes/objects/enums/data classes and their public members.
            lines = text.splitlines()
            i = 0
            brace_depth = 0
            current_decl: dict[str, Any] | None = None
            decl_depth = -1
            while i < len(lines):
                line = lines[i]
                stripped = line.strip()
                # Skip comments
                if stripped.startswith("//") or stripped.startswith("/*") or stripped.startswith("*"):
                    i += 1
                    continue

                if brace_depth == 0:
                    tm = re.match(
                        r"^(?:(?:open|abstract|sealed|data|enum)\s+)*(class|object|interface)\s+([A-Z][A-Za-z0-9_]*)\b",
                        stripped,
                    )
                    if tm and not re.search(r"\b(?:private|internal|protected)\b", stripped.split(tm.group(1))[0]):
                        current_decl = {
                            "kind": tm.group(1),
                            "name": tm.group(2),
                            "members": [],
                        }
                        if re.match(r"^enum\s+class\b", stripped):
                            current_decl["kind"] = "enum class"
                        elif re.match(r"^data\s+class\b", stripped):
                            current_decl["kind"] = "data class"
                        declarations.append(current_decl)
                        decl_depth = 1 if "{" in stripped else 0

                elif current_decl is not None and brace_depth == decl_depth:
                    if re.match(r"^(?:private|internal|protected)\b", stripped):
                        pass
                    elif current_decl["kind"] == "enum class" and re.match(r"^[A-Z][A-Z0-9_]*\b", stripped):
                        em = re.match(r"^([A-Z][A-Z0-9_]*)", stripped)
                        if em:
                            current_decl["members"].append(f"enum {em.group(1)}")
                    else:
                        fm = re.match(r"^(?:suspend\s+|override\s+)*fun\s+([A-Za-z_][A-Za-z0-9_]*)\s*\(", stripped)
                        if fm:
                            sig = stripped
                            open_p = sig.find("(")
                            close_p = find_matching_paren(sig, open_p)
                            j = i + 1
                            while close_p == -1 and j < len(lines):
                                sig += " " + lines[j].strip()
                                close_p = find_matching_paren(sig, open_p)
                                j += 1
                            params_part = sig[open_p + 1 : close_p] if close_p != -1 else sig[open_p + 1 :]
                            param_count = count_top_level_params(params_part)
                            prefix = "suspend fun" if stripped.startswith("suspend ") else "fun"
                            current_decl["members"].append(f"{prefix} {fm.group(1)}(arity={param_count})")
                        else:
                            pm = re.match(r"^(?:override\s+|const\s+)*val\s+([A-Za-z_][A-Za-z0-9_]*)\s*:\s*([^=]+)", stripped)
                            if pm:
                                current_decl["members"].append(
                                    f"val {pm.group(1)}: {normalize_ws(pm.group(2)).rstrip(',')}"
                                )

                # Update brace depth (ignore braces inside string literals/chars roughly)
                code_only = re.sub(r'"(?:\\.|[^"\\])*"', "", line)
                code_only = re.sub(r"//.*", "", code_only)
                brace_depth += code_only.count("{") - code_only.count("}")
                if current_decl is not None:
                    if decl_depth == 0 and brace_depth == 1:
                        decl_depth = 1
                    elif brace_depth == 0 and decl_depth == 1:
                        current_decl = None
                        decl_depth = -1
                i += 1

            files_api[rel] = declarations

    return {
        "zero_compose_dependency": not any("androidx.compose." in e for e in errors),
        "files": files_api,
    }


def extract_uniffi_from_file(text: str) -> dict[str, Any]:
    clean = strip_rust_comments(text)
    records: dict[str, list[str]] = {}
    errors_enum: dict[str, list[str]] = {}
    objects: list[str] = []
    callbacks: dict[str, list[str]] = {}
    top_fns: list[str] = []
    object_methods: dict[str, list[str]] = {}

    # uniffi::Record
    for m in re.finditer(r"#\[derive\([^]]*uniffi::Record[^]]*\)\]\s*pub\s+struct\s+([A-Za-z0-9_]+)\s*\{", clean):
        name = m.group(1)
        close_idx = find_matching_brace(clean, m.end() - 1)
        body = clean[m.end() : close_idx]
        fields = [
            f"{fm.group(1)}: {normalize_ws(fm.group(2))}"
            for fm in re.finditer(r"pub\s+([a-zA-Z0-9_]+)\s*:\s*([^,\n]+)", body)
        ]
        records[name] = fields

    # uniffi::Error
    for m in re.finditer(r"#\[derive\([^]]*uniffi::Error[^]]*\)\]\s*pub\s+enum\s+([A-Za-z0-9_]+)\s*\{", clean):
        name = m.group(1)
        close_idx = find_matching_brace(clean, m.end() - 1)
        body = clean[m.end() : close_idx]
        variants = re.findall(r"^\s*([A-Z][A-Za-z0-9_]*)\b", body, re.MULTILINE)
        errors_enum[name] = variants

    # uniffi::Object
    for m in re.finditer(r"#\[derive\([^]]*uniffi::Object[^]]*\)\]\s*pub\s+struct\s+([A-Za-z0-9_]+)\b", clean):
        objects.append(m.group(1))

    # callback interfaces
    for m in re.finditer(
        r"#\[uniffi::export\s*\(\s*callback_interface\s*\)\s*\]\s*pub\s+trait\s+([A-Za-z0-9_]+)[^{]*\{",
        clean,
    ):
        name = m.group(1)
        close_idx = find_matching_brace(clean, m.end() - 1)
        body = clean[m.end() : close_idx]
        methods = [
            re.sub(r",\s*\)", ")", re.sub(r"\(\s+", "(", normalize_ws(fm.group(1))))
            for fm in re.finditer(r"(fn\s+[a-zA-Z0-9_]+\s*\([^)]*\)(?:\s*->\s*[^;{]+)?)", body)
        ]
        callbacks[name] = methods

    # top-level #[uniffi::export] pub fn
    for m in re.finditer(
        r"#\[uniffi::export\]\s*(?:#\[[^\]]+\]\s*)*pub\s+fn\s+([a-zA-Z0-9_]+)\s*\(",
        clean,
    ):
        top_fns.append(m.group(1))

    # #[uniffi::export] impl Object
    for m in re.finditer(
        r"#\[uniffi::export\]\s*impl\s+([A-Za-z0-9_]+)\s*\{",
        clean,
    ):
        obj_name = m.group(1)
        close_idx = find_matching_brace(clean, m.end() - 1)
        body = clean[m.end() : close_idx]
        methods = re.findall(r"pub\s+fn\s+([a-zA-Z0-9_]+)\s*\(", body)
        object_methods[obj_name] = methods

    return {
        "records": records,
        "errors": errors_enum,
        "objects": objects,
        "callbacks": callbacks,
        "functions": top_fns,
        "object_methods": object_methods,
    }


def extract_mobile_ffi(root: pathlib.Path, errors: list[str]) -> dict[str, Any]:
    uniffi_toml_path = root / "crates/aether-mobile-ffi/uniffi.toml"
    uniffi_cfg: dict[str, Any] = {}
    if uniffi_toml_path.is_file():
        uniffi_cfg = tomllib.loads(read_text(uniffi_toml_path))
    else:
        errors.append("missing crates/aether-mobile-ffi/uniffi.toml")

    merged: dict[str, Any] = {
        "uniffi_config": uniffi_cfg,
        "records": {},
        "errors": {},
        "objects": [],
        "callbacks": {},
        "functions": [],
        "object_methods": {},
    }

    for rel in (
        "crates/aether-mobile-ffi/src/lib.rs",
        "crates/aether-mobile-ffi/src/agent_hub_ffi.rs",
    ):
        p = root / rel
        if not p.is_file():
            errors.append(f"missing FFI source: {rel}")
            continue
        parsed = extract_uniffi_from_file(read_text(p))
        merged["records"].update(parsed["records"])
        merged["errors"].update(parsed["errors"])
        merged["objects"].extend(parsed["objects"])
        merged["callbacks"].update(parsed["callbacks"])
        merged["functions"].extend(parsed["functions"])
        merged["object_methods"].update(parsed["object_methods"])

    merged["records"] = dict(sorted(merged["records"].items()))
    merged["errors"] = dict(sorted(merged["errors"].items()))
    merged["objects"] = sorted(set(merged["objects"]))
    merged["callbacks"] = dict(sorted(merged["callbacks"].items()))
    merged["functions"] = sorted(merged["functions"])
    merged["object_methods"] = dict(sorted(merged["object_methods"].items()))
    return merged


def extract_c_abi(root: pathlib.Path, errors: list[str]) -> dict[str, Any]:
    p = root / "crates/aether-c-abi/src/lib.rs"
    if not p.is_file():
        errors.append("missing crates/aether-c-abi/src/lib.rs")
        return {"symbols": []}
    clean = strip_rust_comments(read_text(p))
    symbols = sorted(
        re.findall(r'pub\s+(?:unsafe\s+)?extern\s+"C"\s+fn\s+([a-zA-Z0-9_]+)\s*\(', clean)
    )
    return {"symbols": symbols}


def build_snapshot(root: pathlib.Path) -> tuple[dict[str, Any], list[str]]:
    errors: list[str] = []
    snapshot = {
        "schemaVersion": SNAPSHOT_SCHEMA_VERSION,
        "versions": extract_versions(root, errors),
        "protocol": extract_protocol(root, errors),
        "android_sdk": extract_android_sdk(root, errors),
        "mobile_ffi": extract_mobile_ffi(root, errors),
        "c_abi": extract_c_abi(root, errors),
        "planned_reservations": PLANNED_RESERVATIONS,
    }
    return snapshot, errors


def diff_json(expected: Any, actual: Any, prefix: str = "") -> list[str]:
    diffs: list[str] = []
    if type(expected) is not type(actual):
        diffs.append(f"{prefix or '<root>'}: type changed {type(expected).__name__} -> {type(actual).__name__} ({expected!r} -> {actual!r})")
        return diffs
    if isinstance(expected, dict):
        all_keys = sorted(set(expected) | set(actual))
        for k in all_keys:
            p = f"{prefix}.{k}" if prefix else k
            if k not in expected:
                diffs.append(f"+ {p}: {actual[k]!r}")
            elif k not in actual:
                diffs.append(f"- {p}: {expected[k]!r}")
            else:
                diffs.extend(diff_json(expected[k], actual[k], p))
    elif isinstance(expected, list):
        if expected != actual:
            diffs.append(f"~ {prefix}: list drift")
            if all(isinstance(x, str) for x in expected + actual):
                exp_set, act_set = set(expected), set(actual)
                for item in sorted(exp_set - act_set):
                    diffs.append(f"  - {prefix}[]: {item}")
                for item in sorted(act_set - exp_set):
                    diffs.append(f"  + {prefix}[]: {item}")
                if exp_set == act_set:
                    diffs.append(f"  ! {prefix}: order changed (len={len(actual)})")
            else:
                max_len = max(len(expected), len(actual))
                for idx in range(max_len):
                    item_path = f"{prefix}[{idx}]"
                    if idx >= len(expected):
                        diffs.append(f"+ {item_path}: {actual[idx]!r}")
                    elif idx >= len(actual):
                        diffs.append(f"- {item_path}: {expected[idx]!r}")
                    elif expected[idx] != actual[idx]:
                        diffs.extend(diff_json(expected[idx], actual[idx], item_path))
    elif expected != actual:
        diffs.append(f"~ {prefix}: {expected!r} -> {actual!r}")
    return diffs


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true", help="Verify current repo matches baseline snapshot (default)")
    mode.add_argument("--write", action="store_true", help="Regenerate baseline snapshot from current repo")
    parser.add_argument("--repo-root", type=pathlib.Path, default=DEFAULT_REPO_ROOT)
    parser.add_argument("--snapshot", type=pathlib.Path, default=None)
    args = parser.parse_args()

    repo_root = args.repo_root.resolve()
    snapshot_path = (args.snapshot or (repo_root / DEFAULT_SNAPSHOT_REL)).resolve()

    try:
        current, errors = build_snapshot(repo_root)
    except (OSError, ValueError, KeyError) as exc:
        print(f"FAIL [verify-sdk-contracts] extraction error: {exc}", file=sys.stderr)
        return 1

    if errors:
        print("FAIL [verify-sdk-contracts] invariant violations:", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1

    if args.write:
        snapshot_path.parent.mkdir(parents=True, exist_ok=True)
        snapshot_path.write_text(
            json.dumps(current, indent=2, ensure_ascii=False) + "\n",
            encoding="utf-8",
            newline="\n",
        )
        print(f"WROTE [verify-sdk-contracts] {snapshot_path}")
        return 0

    if not snapshot_path.is_file():
        print(f"FAIL [verify-sdk-contracts] missing snapshot: {snapshot_path}", file=sys.stderr)
        return 1

    expected = json.loads(read_text(snapshot_path))
    diffs = diff_json(expected, current)
    if diffs:
        print(f"FAIL [verify-sdk-contracts] contract drift detected ({len(diffs)} item(s)):", file=sys.stderr)
        for line in diffs:
            print(f"  {line}", file=sys.stderr)
        return 1

    print(
        f"PASS [verify-sdk-contracts] version={current['versions']['canonical']} "
        f"alpn={list(current['protocol']['alpn'].values())} "
        f"control_variants={len(current['protocol']['control_message_variants_ordered'])} "
        f"tunnel_tags={len(current['protocol']['tunnel_stream_kinds'])} "
        f"c_abi={len(current['c_abi']['symbols'])} "
        f"ffi_funcs={len(current['mobile_ffi']['functions'])}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
