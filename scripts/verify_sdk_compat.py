#!/usr/bin/env python3
"""N-1 backward-compatibility verifier for AetherDesk SDK and protocol contracts.

Compares the current contract snapshot against the previous-version baseline and
fails closed on any breaking removal or redefinition. Additive changes (new
protocol values, new public API members, new symbols) are allowed.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import re
import sys
from typing import Any

DEFAULT_REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
CURRENT_REL = "contracts/sdk-contract-snapshot.json"
BASELINE_REL = "contracts/sdk-compat-baseline.json"
SCHEMA_VERSION = 1
SEMVER_RE = re.compile(r"^(\d+)\.(\d+)\.(\d+)$")


def read_json(path: pathlib.Path) -> Any:
    return json.loads(path.read_text(encoding="utf-8").replace("\r\n", "\n"))


def canonical_sha256(value: Any) -> str:
    payload = json.dumps(
        value, ensure_ascii=False, sort_keys=True, separators=(",", ":")
    ).encode("utf-8")
    return hashlib.sha256(payload).hexdigest()


def parse_semver(value: Any, label: str, errors: list[str]) -> tuple[int, int, int] | None:
    if not isinstance(value, str) or not SEMVER_RE.fullmatch(value):
        errors.append(f"{label}: expected X.Y.Z semver, got {value!r}")
        return None
    return tuple(int(part) for part in SEMVER_RE.fullmatch(value).groups())  # type: ignore[return-value]


def require_dict(value: Any, label: str, errors: list[str]) -> dict[str, Any]:
    if not isinstance(value, dict):
        errors.append(f"{label}: expected object, got {type(value).__name__}")
        return {}
    return value


def check_equal_map(
    old: Any, new: Any, path: str, errors: list[str]
) -> None:
    """Every baseline key must survive with an identical value; additions are allowed."""
    old_map = require_dict(old, f"{path} (baseline)", errors)
    new_map = require_dict(new, f"{path} (current)", errors)
    for key, expected in old_map.items():
        if key not in new_map:
            errors.append(f"{path}.{key}: removed (was {expected!r})")
        elif new_map[key] != expected:
            errors.append(
                f"{path}.{key}: changed from {expected!r} to {new_map[key]!r}"
            )


def check_nested_subset(
    old: Any, new: Any, path: str, errors: list[str]
) -> None:
    """Recursively require baseline keys/values to be preserved."""
    if isinstance(old, dict):
        if not isinstance(new, dict):
            errors.append(f"{path}: expected object, got {type(new).__name__}")
            return
        for key, expected in old.items():
            if key not in new:
                errors.append(f"{path}.{key}: removed")
            else:
                check_nested_subset(expected, new[key], f"{path}.{key}", errors)
        return
    if old != new:
        errors.append(f"{path}: changed from {old!r} to {new!r}")


def check_ordered_prefix(
    old: Any, new: Any, path: str, errors: list[str]
) -> None:
    """Baseline order must be preserved as an exact prefix; additions append at the end."""
    old_list = old if isinstance(old, list) else []
    new_list = new if isinstance(new, list) else []
    if not isinstance(old, list) or not isinstance(new, list):
        errors.append(f"{path}: expected lists in baseline and current snapshot")
        return
    if len(new_list) < len(old_list) or new_list[: len(old_list)] != old_list:
        for index, expected in enumerate(old_list):
            if index >= len(new_list):
                errors.append(f"{path}[{index}]: removed {expected!r}")
            elif new_list[index] != expected:
                errors.append(
                    f"{path}[{index}]: order/value changed from {expected!r} to {new_list[index]!r}"
                )
                break


def check_members_preserved(
    old: Any, new: Any, path: str, errors: list[str]
) -> None:
    """Baseline entries must all still exist; additions are allowed in any order."""
    if not isinstance(old, list) or not isinstance(new, list):
        errors.append(f"{path}: expected lists in baseline and current snapshot")
        return
    new_set = set(new)
    for item in old:
        if item not in new_set:
            errors.append(f"{path}: removed {item!r}")


def check_versions(old: dict[str, Any], new: dict[str, Any], errors: list[str]) -> None:
    old_canonical = old.get("canonical")
    new_canonical = new.get("canonical")
    old_semver = parse_semver(old_canonical, "versions.canonical (baseline)", errors)
    new_semver = parse_semver(new_canonical, "versions.canonical (current)", errors)
    if old_semver and new_semver and new_semver < old_semver:
        errors.append(
            f"versions.canonical: regressed from {old_canonical} to {new_canonical}"
        )

    old_sources = require_dict(old.get("sources"), "versions.sources (baseline)", errors)
    new_sources = require_dict(new.get("sources"), "versions.sources (current)", errors)
    for key in old_sources:
        if key not in new_sources:
            errors.append(f"versions.sources.{key}: removed")
        elif new_sources[key] != new_canonical:
            errors.append(
                f"versions.sources.{key}: must match current canonical {new_canonical!r}, got {new_sources[key]!r}"
            )

    old_maven = require_dict(old.get("android_maven"), "versions.android_maven (baseline)", errors)
    new_maven = require_dict(new.get("android_maven"), "versions.android_maven (current)", errors)
    for key, expected in old_maven.items():
        if key == "version":
            continue
        if key not in new_maven:
            errors.append(f"versions.android_maven.{key}: removed")
        elif new_maven[key] != expected:
            errors.append(
                f"versions.android_maven.{key}: changed from {expected!r} to {new_maven[key]!r}"
            )
    old_maven_version = old_maven.get("version")
    new_maven_version = new_maven.get("version")
    if new_maven_version != new_canonical:
        errors.append(
            f"versions.android_maven.version: must match current canonical {new_canonical!r}, got {new_maven_version!r}"
        )
    old_maven_semver = parse_semver(old_maven_version, "versions.android_maven.version (baseline)", errors)
    new_maven_semver = parse_semver(new_maven_version, "versions.android_maven.version (current)", errors)
    if old_maven_semver and new_maven_semver and new_maven_semver < old_maven_semver:
        errors.append(
            f"versions.android_maven.version: regressed from {old_maven_version} to {new_maven_version}"
        )


def check_protocol(old: dict[str, Any], new: dict[str, Any], errors: list[str]) -> None:
    for key in (
        "alpn",
        "versions",
        "wire_constants",
        "datagram_kinds",
        "stream_kinds",
        "feature_flags",
        "control_message_wire_kind_ids",
        "tunnel_stream_kinds",
    ):
        check_equal_map(old.get(key), new.get(key), f"protocol.{key}", errors)
    check_ordered_prefix(
        old.get("control_message_variants_ordered"),
        new.get("control_message_variants_ordered"),
        "protocol.control_message_variants_ordered",
        errors,
    )


def check_android_sdk(old: dict[str, Any], new: dict[str, Any], errors: list[str]) -> None:
    if old.get("zero_compose_dependency") is not True:
        errors.append("android_sdk.zero_compose_dependency: baseline must be true")
    if new.get("zero_compose_dependency") is not True:
        errors.append("android_sdk.zero_compose_dependency: must remain true")

    old_files = require_dict(old.get("files"), "android_sdk.files (baseline)", errors)
    new_files = require_dict(new.get("files"), "android_sdk.files (current)", errors)
    for file_path, old_entries in old_files.items():
        if file_path not in new_files:
            errors.append(f"android_sdk.files: removed file {file_path}")
            continue
        new_entries = new_files[file_path]
        if not isinstance(old_entries, list) or not isinstance(new_entries, list):
            errors.append(f"android_sdk.files[{file_path}]: expected lists")
            continue
        by_identity = {
            (entry.get("kind"), entry.get("name")): entry
            for entry in new_entries
            if isinstance(entry, dict)
        }
        for old_entry in old_entries:
            if not isinstance(old_entry, dict):
                continue
            identity = (old_entry.get("kind"), old_entry.get("name"))
            new_entry = by_identity.get(identity)
            if new_entry is None:
                errors.append(
                    f"android_sdk.files[{file_path}]: removed {identity[0]} {identity[1]}"
                )
                continue
            check_members_preserved(
                old_entry.get("members"),
                new_entry.get("members"),
                f"android_sdk.files[{file_path}].{identity[1]}",
                errors,
            )


def check_mobile_ffi(old: dict[str, Any], new: dict[str, Any], errors: list[str]) -> None:
    check_nested_subset(
        old.get("uniffi_config"), new.get("uniffi_config"), "mobile_ffi.uniffi_config", errors
    )

    old_records = require_dict(old.get("records"), "mobile_ffi.records (baseline)", errors)
    new_records = require_dict(new.get("records"), "mobile_ffi.records (current)", errors)
    for record, old_fields in old_records.items():
        if record not in new_records:
            errors.append(f"mobile_ffi.records.{record}: removed record")
            continue
        check_ordered_prefix(
            old_fields, new_records[record], f"mobile_ffi.records.{record}", errors
        )

    old_errors = require_dict(old.get("errors"), "mobile_ffi.errors (baseline)", errors)
    new_errors = require_dict(new.get("errors"), "mobile_ffi.errors (current)", errors)
    for error_name, old_variants in old_errors.items():
        if error_name not in new_errors:
            errors.append(f"mobile_ffi.errors.{error_name}: removed error")
            continue
        check_members_preserved(
            old_variants, new_errors[error_name], f"mobile_ffi.errors.{error_name}", errors
        )

    check_members_preserved(
        old.get("objects"), new.get("objects"), "mobile_ffi.objects", errors
    )
    check_members_preserved(
        old.get("functions"), new.get("functions"), "mobile_ffi.functions", errors
    )

    old_callbacks = require_dict(old.get("callbacks"), "mobile_ffi.callbacks (baseline)", errors)
    new_callbacks = require_dict(new.get("callbacks"), "mobile_ffi.callbacks (current)", errors)
    for callback, old_members in old_callbacks.items():
        if callback not in new_callbacks:
            errors.append(f"mobile_ffi.callbacks.{callback}: removed callback")
            continue
        check_members_preserved(
            old_members, new_callbacks[callback], f"mobile_ffi.callbacks.{callback}", errors
        )

    old_methods = require_dict(
        old.get("object_methods"), "mobile_ffi.object_methods (baseline)", errors
    )
    new_methods = require_dict(
        new.get("object_methods"), "mobile_ffi.object_methods (current)", errors
    )
    for object_name, old_list in old_methods.items():
        if object_name not in new_methods:
            errors.append(f"mobile_ffi.object_methods.{object_name}: removed object")
            continue
        check_members_preserved(
            old_list,
            new_methods[object_name],
            f"mobile_ffi.object_methods.{object_name}",
            errors,
        )


def check_c_abi(old: dict[str, Any], new: dict[str, Any], errors: list[str]) -> None:
    check_members_preserved(
        old.get("symbols"), new.get("symbols"), "c_abi.symbols", errors
    )


def verify(current: dict[str, Any], baseline_wrapper: dict[str, Any]) -> list[str]:
    errors: list[str] = []
    if current.get("schemaVersion") != SCHEMA_VERSION:
        errors.append(
            f"current snapshot schemaVersion: expected {SCHEMA_VERSION}, got {current.get('schemaVersion')!r}"
        )
    if baseline_wrapper.get("schemaVersion") != SCHEMA_VERSION:
        errors.append(
            f"baseline wrapper schemaVersion: expected {SCHEMA_VERSION}, got {baseline_wrapper.get('schemaVersion')!r}"
        )
    baseline = require_dict(baseline_wrapper.get("snapshot"), "baseline.snapshot", errors)
    if baseline.get("schemaVersion") != SCHEMA_VERSION:
        errors.append(
            f"baseline snapshot schemaVersion: expected {SCHEMA_VERSION}, got {baseline.get('schemaVersion')!r}"
        )
    provenance = require_dict(
        baseline_wrapper.get("provenance"), "baseline.provenance", errors
    )
    if provenance.get("snapshotCanonicalSha256") != canonical_sha256(baseline):
        errors.append(
            "baseline.provenance.snapshotCanonicalSha256 does not match baseline.snapshot content"
        )
    baseline_version = baseline_wrapper.get("baselineVersion")
    actual_baseline_version = baseline.get("versions", {}).get("canonical")
    if baseline_version != actual_baseline_version:
        errors.append(
            f"baselineVersion {baseline_version!r} does not match snapshot canonical {actual_baseline_version!r}"
        )

    for section in ("versions", "protocol", "android_sdk", "mobile_ffi", "c_abi"):
        if not isinstance(current.get(section), dict):
            errors.append(f"current snapshot missing object section '{section}'")
        if not isinstance(baseline.get(section), dict):
            errors.append(f"baseline snapshot missing object section '{section}'")
    if errors:
        return errors

    check_versions(baseline["versions"], current["versions"], errors)
    check_protocol(baseline["protocol"], current["protocol"], errors)
    check_android_sdk(baseline["android_sdk"], current["android_sdk"], errors)
    check_mobile_ffi(baseline["mobile_ffi"], current["mobile_ffi"], errors)
    check_c_abi(baseline["c_abi"], current["c_abi"], errors)
    return errors


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check",
        action="store_true",
        help="verify N-1 compatibility (default and only mode)",
    )
    parser.add_argument(
        "--repo-root",
        default=str(DEFAULT_REPO_ROOT),
        help="repository root to verify (default: parent of this script)",
    )
    args = parser.parse_args()

    repo_root = pathlib.Path(args.repo_root).resolve()
    current_path = repo_root / CURRENT_REL
    baseline_path = repo_root / BASELINE_REL
    try:
        current = read_json(current_path)
        baseline_wrapper = read_json(baseline_path)
    except (OSError, ValueError) as exc:
        print(f"FAIL [verify-sdk-compat]: {exc}", file=sys.stderr)
        return 2

    errors = verify(current, baseline_wrapper)
    if errors:
        print(
            f"FAIL [verify-sdk-compat]: {len(errors)} N-1 compatibility violation(s):",
            file=sys.stderr,
        )
        for error in errors:
            print(f"  - {error}", file=sys.stderr)
        return 1

    baseline_version = baseline_wrapper.get("baselineVersion")
    current_version = current.get("versions", {}).get("canonical")
    print(
        f"PASS [verify-sdk-compat] N-1 baseline {baseline_version} -> current {current_version}: "
        "no breaking removals or redefinitions in versions, protocol, Android SDK, mobile FFI, or C ABI."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
