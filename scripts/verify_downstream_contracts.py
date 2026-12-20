#!/usr/bin/env python3
"""Read-only verifier for downstream consumer contracts pinned by Spatial Workbench.

Checks frozen aether-desk protocol constants and the frozen Android SDK 0.8.4
static Maven directory against contracts/downstream-consumers.json.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import sys
from typing import Any

DEFAULT_REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
CONSUMERS_REL = "contracts/downstream-consumers.json"
CURRENT_SNAPSHOT_REL = "contracts/sdk-contract-snapshot.json"
SCHEMA_VERSION = 1


def read_text(path: pathlib.Path) -> str:
    return path.read_text(encoding="utf-8").replace("\r\n", "\n")


def read_json(path: pathlib.Path) -> Any:
    return json.loads(read_text(path))


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def normalize_variant(raw: bytes, basis: str) -> bytes:
    lf = raw.replace(b"\r\n", b"\n")
    if basis == "raw":
        return raw
    if basis == "lf":
        return lf
    if basis == "crlf":
        return lf.replace(b"\n", b"\r\n")
    raise ValueError(f"unknown hash basis: {basis!r}")


def parse_sha256sums(path: pathlib.Path) -> dict[str, str]:
    entries: dict[str, str] = {}
    for line_no, line in enumerate(read_text(path).splitlines(), start=1):
        if not line.strip():
            continue
        parts = line.split()
        if len(parts) != 2 or len(parts[0]) != 64:
            raise ValueError(f"{path}:{line_no}: malformed SHA256SUMS line: {line!r}")
        digest, name = parts
        entries[name] = digest.lower()
    return entries


def lookup_snapshot_path(snapshot: Any, path: list[str]) -> Any:
    node = snapshot
    for key in path:
        if not isinstance(node, dict) or key not in node:
            return None
        node = node[key]
    return node


def verify_consumer(
    repo_root: pathlib.Path, consumer: dict[str, Any], current_snapshot: dict[str, Any]
) -> list[str]:
    errors: list[str] = []
    label = consumer.get("id", "<unknown>")

    frozen_constants = consumer.get("frozenConstants")
    if not isinstance(frozen_constants, list) or not frozen_constants:
        errors.append(f"{label}: frozenConstants must be a non-empty list")
        frozen_constants = []
    for constant in frozen_constants:
        cid = constant.get("id", "<unknown>")
        value = constant.get("value")
        if not isinstance(value, str) or not value:
            errors.append(f"{label}.{cid}: missing string value")
            continue
        sources = constant.get("sources")
        if not isinstance(sources, list) or not sources:
            errors.append(f"{label}.{cid}: missing source evidence list")
            continue
        for source in sources:
            rel = source.get("path")
            needle = source.get("needle")
            if not isinstance(rel, str) or not isinstance(needle, str):
                errors.append(f"{label}.{cid}: malformed source entry {source!r}")
                continue
            path = repo_root / rel
            if not path.is_file():
                errors.append(f"{label}.{cid}: source file missing: {rel}")
                continue
            if needle not in read_text(path):
                errors.append(
                    f"{label}.{cid}: {rel} no longer contains expected pinned source {needle!r}"
                )
        snapshot_path = constant.get("snapshotPath")
        if snapshot_path:
            actual = lookup_snapshot_path(current_snapshot, snapshot_path)
            if actual != value:
                errors.append(
                    f"{label}.{cid}: snapshot {'/'.join(snapshot_path)} is {actual!r}, expected {value!r}"
                )

    sdk_pin = consumer.get("sdkPin")
    if not isinstance(sdk_pin, dict):
        errors.append(f"{label}: missing sdkPin object")
    else:
        pin_version = sdk_pin.get("version")
        coordinate = sdk_pin.get("coordinate")
        maven_dir_rel = sdk_pin.get("mavenDir")
        sha_file_rel = sdk_pin.get("sha256sumsFile")
        artifacts = sdk_pin.get("artifacts")
        if not isinstance(pin_version, str) or not isinstance(maven_dir_rel, str):
            errors.append(f"{label}.sdkPin: missing version or mavenDir")
        elif not maven_dir_rel.rstrip("/").endswith("/" + pin_version):
            errors.append(
                f"{label}.sdkPin: mavenDir {maven_dir_rel!r} does not end with pinned version {pin_version!r}"
            )
        if isinstance(coordinate, str) and isinstance(pin_version, str):
            if not coordinate.endswith(":" + pin_version):
                errors.append(
                    f"{label}.sdkPin: coordinate {coordinate!r} does not match pinned version {pin_version!r}"
                )
        current_version = (
            current_snapshot.get("versions", {}).get("canonical")
            if isinstance(current_snapshot.get("versions"), dict)
            else None
        )
        if current_version == pin_version:
            errors.append(
                f"{label}.sdkPin: frozen SDK {pin_version} is also the current canonical version; "
                "the frozen static Maven directory must not be overwritten by the current release"
            )

        if not isinstance(maven_dir_rel, str) or not isinstance(sha_file_rel, str):
            return errors
        maven_dir = repo_root / maven_dir_rel
        sha_file = repo_root / sha_file_rel
        if not maven_dir.is_dir():
            errors.append(f"{label}.sdkPin: frozen Maven directory missing: {maven_dir_rel}")
            return errors
        if not sha_file.is_file():
            errors.append(f"{label}.sdkPin: SHA256SUMS.txt missing: {sha_file_rel}")
            return errors
        try:
            recorded = parse_sha256sums(sha_file)
        except (OSError, ValueError) as exc:
            errors.append(f"{label}.sdkPin: {exc}")
            return errors

        if not isinstance(artifacts, list) or not artifacts:
            errors.append(f"{label}.sdkPin: missing artifacts list")
            return errors
        expected_names = set()
        for artifact in artifacts:
            file_name = artifact.get("file")
            expected_sha = artifact.get("sha256")
            expected_bytes = artifact.get("bytes")
            hash_mode = artifact.get("hashMode")
            sums_basis = artifact.get("sha256sumsBasis")
            if not all(isinstance(v, str) and v for v in (file_name, expected_sha, hash_mode, sums_basis)):
                errors.append(f"{label}.sdkPin: malformed artifact entry {artifact!r}")
                continue
            expected_names.add(file_name)
            path = maven_dir / file_name
            if not path.is_file():
                errors.append(f"{label}.sdkPin: missing artifact {maven_dir_rel}/{file_name}")
                continue
            raw = path.read_bytes()
            try:
                authoritative_bytes = normalize_variant(raw, hash_mode)
                sums_bytes = normalize_variant(raw, sums_basis)
            except ValueError as exc:
                errors.append(f"{label}.sdkPin.{file_name}: {exc}")
                continue
            if isinstance(expected_bytes, int) and len(authoritative_bytes) != expected_bytes:
                errors.append(
                    f"{label}.sdkPin: {file_name} {hash_mode} size is "
                    f"{len(authoritative_bytes)} bytes, expected {expected_bytes}"
                )
            authoritative = sha256_bytes(authoritative_bytes)
            sums_digest = sha256_bytes(sums_bytes)
            if authoritative != expected_sha.lower():
                errors.append(
                    f"{label}.sdkPin: {file_name} {hash_mode} SHA-256 is {authoritative}, expected {expected_sha}"
                )
            if file_name not in recorded:
                errors.append(f"{label}.sdkPin: SHA256SUMS.txt missing entry for {file_name}")
            elif recorded[file_name] != sums_digest:
                errors.append(
                    f"{label}.sdkPin: SHA256SUMS.txt {file_name} is {recorded[file_name]}, "
                    f"expected {sums_basis} SHA-256 {sums_digest}"
                )

        extra_entries = sorted(set(recorded) - expected_names)
        if extra_entries:
            errors.append(
                f"{label}.sdkPin: SHA256SUMS.txt has unrecorded entries: {', '.join(extra_entries)}"
            )
    return errors


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check",
        action="store_true",
        help="verify downstream consumer contracts (default and only mode)",
    )
    parser.add_argument(
        "--repo-root",
        default=str(DEFAULT_REPO_ROOT),
        help="repository root to verify (default: parent of this script)",
    )
    args = parser.parse_args()

    repo_root = pathlib.Path(args.repo_root).resolve()
    try:
        manifest = read_json(repo_root / CONSUMERS_REL)
        current_snapshot = read_json(repo_root / CURRENT_SNAPSHOT_REL)
    except (OSError, ValueError) as exc:
        print(f"FAIL [verify-downstream-contracts]: {exc}", file=sys.stderr)
        return 2

    errors: list[str] = []
    if manifest.get("schemaVersion") != SCHEMA_VERSION:
        errors.append(
            f"manifest schemaVersion: expected {SCHEMA_VERSION}, got {manifest.get('schemaVersion')!r}"
        )
    consumers = manifest.get("consumers")
    if not isinstance(consumers, list) or not consumers:
        errors.append("manifest consumers must be a non-empty list")
        consumers = []
    for consumer in consumers:
        if not isinstance(consumer, dict):
            errors.append(f"malformed consumer entry: {consumer!r}")
            continue
        if not isinstance(consumer.get("id"), str) or not consumer["id"]:
            errors.append(f"malformed consumer entry (missing id): {consumer!r}")
            continue
        errors.extend(verify_consumer(repo_root, consumer, current_snapshot))

    if errors:
        print(
            f"FAIL [verify-downstream-contracts]: {len(errors)} violation(s):",
            file=sys.stderr,
        )
        for error in errors:
            print(f"  - {error}", file=sys.stderr)
        return 1

    ids = ", ".join(str(c.get("id")) for c in consumers)
    print(
        f"PASS [verify-downstream-contracts] {len(consumers)} consumer contract(s) verified: {ids}."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
