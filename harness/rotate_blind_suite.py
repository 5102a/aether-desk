#!/usr/bin/env python3
"""Deterministically rotate an external private blind-evaluation manifest.

The public repository stores only the task-family contract and this generator.
Private prompts, reference patches, verifier commands, expected exit codes and
the rotating nonce live in a manifest outside the repository. The generator
selects variants for one round, emits a runnable suite when explicitly asked,
and writes a redacted report that never includes prompt text or sealed assets.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import re
import sys
from typing import Any

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from harness import agent_eval  # noqa: E402

DEFAULT_CONTRACT = (
    REPO_ROOT / "harness" / "suites" / "okr-blind-rotation-v1.contract.json"
)
ROUND_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$")


class RotationError(agent_eval.SuiteError):
    """Raised when a private manifest violates the public contract."""


def canonical_json(payload: Any) -> str:
    return json.dumps(payload, ensure_ascii=False, sort_keys=True, separators=(",", ":"))


def sha256_bytes(payload: bytes) -> str:
    return hashlib.sha256(payload).hexdigest()


def sha256_text(text: str) -> str:
    return sha256_bytes(text.encode("utf-8"))


def _is_within(path: pathlib.Path, parent: pathlib.Path) -> bool:
    try:
        path.resolve().relative_to(parent.resolve())
        return True
    except ValueError:
        return False


def _six_byte_digest(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).digest()[:6].hex()


def _select_variant(
    *,
    round_namespace: str,
    family_id: str,
    variants: list[dict[str, Any]],
    seed: str,
    variant_index: int | None = None,
) -> dict[str, Any]:
    if not variants:
        raise RotationError(f"family {family_id} must provide at least one private variant")
    if variant_index is not None:
        if not 0 <= variant_index < len(variants):
            raise RotationError(f"variant_index {variant_index} is out of range for {family_id}")
        return variants[variant_index]
    digest = hashlib.sha256(
        f"{seed}\0{round_namespace}\0{family_id}".encode("utf-8")
    ).digest()
    return variants[int.from_bytes(digest[:8], "big") % len(variants)]


def _task_id(round_namespace: str, family_id: str, variant_id: str, nonce: str) -> str:
    return f"{family_id}-{_six_byte_digest(f'{round_namespace}\0{family_id}\0{variant_id}\0{nonce}')}"


def _manifest_variants(
    family: dict[str, Any],
    manifest_families: dict[str, Any],
    family_id: str,
) -> list[dict[str, Any]]:
    raw = manifest_families.get(family_id)
    if raw is None:
        return family.get("variants", [])
    if isinstance(raw, list):
        return raw
    if isinstance(raw, dict):
        variants = raw.get("variants")
        if isinstance(variants, list):
            return variants
    raise RotationError(f"manifest family {family_id} must be a list or object with variants")


def _merge_manifest(
    contract: dict[str, Any], manifest: dict[str, Any]
) -> tuple[dict[str, Any], dict[str, Any]]:
    if manifest.get("contract_id") not in (None, contract["contract_id"]):
        raise RotationError("manifest contract_id does not match the public contract")
    if manifest.get("contract_version") not in (None, contract["contract_version"]):
        raise RotationError("manifest contract_version does not match the public contract")
    manifest_families = manifest.get("families")
    if isinstance(manifest_families, list):
        manifest_families = {
            item.get("id"): item for item in manifest_families if isinstance(item, dict)
        }
    if not isinstance(manifest_families, dict):
        raise RotationError("private manifest must provide a families mapping")
    return manifest_families, {
        str(key): value for key, value in manifest.items() if key not in {"families", "suite"}
    }


def _variant_value(
    *,
    variant: dict[str, Any],
    family: dict[str, Any],
    manifest_family: Any,
    variant_id: str,
    key: str,
    default: Any = None,
) -> Any:
    value = variant.get(key)
    if value is None and isinstance(manifest_family, dict):
        value = manifest_family.get(key)
    if value is None:
        value = family.get(key, default)
    return value


def build_round(
    *,
    round_id: str,
    contract: dict[str, Any],
    manifest: dict[str, Any],
    seed: str | None = None,
    round_namespace: str | None = None,
    variant_index: int | None = None,
    manifest_sha256: str | None = None,
) -> tuple[dict[str, Any], dict[str, Any]]:
    """Return (run_capable_suite, redacted_round_report)."""

    if not isinstance(round_id, str) or not ROUND_RE.fullmatch(round_id):
        raise RotationError("round id must match ^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$")
    manifest_families, manifest_meta = _merge_manifest(contract, manifest)
    seed_text = seed or str(manifest_meta.get("seed") or "okr-blind-rotation-v1")
    namespace = round_namespace or str(manifest_meta.get("round_namespace") or contract["contract_id"])
    nonce = str(manifest_meta.get("nonce") or "public-contract-default")
    round_hash = sha256_text(f"{seed_text}\0{namespace}\0{round_id}")

    suite_tasks: list[dict[str, Any]] = []
    task_summaries: list[dict[str, Any]] = []
    for family in contract["families"]:
        family_id = family["id"]
        manifest_family = manifest_families.get(family_id)
        variants = _manifest_variants(family, manifest_families, family_id)
        if not variants:
            raise RotationError(
                f"private manifest needs at least one sealed variant for {family_id}"
            )
        selected = _select_variant(
            round_namespace=f"{namespace}:{round_id}",
            family_id=family_id,
            variants=variants,
            seed=seed_text,
            variant_index=variant_index,
        )
        if not isinstance(selected, dict):
            raise RotationError(f"family {family_id} selected variant must be an object")
        variant_id = agent_eval._require_nonempty_string(
            selected.get("variant_id"), f"{family_id}.variant_id"
        )
        task_id = _task_id(f"{namespace}:{round_id}", family_id, variant_id, nonce)
        requirement = _variant_value(
            variant=selected,
            family=family,
            manifest_family=manifest_family,
            variant_id=variant_id,
            key="requirement",
        )
        if not isinstance(requirement, str) or not requirement.strip():
            raise RotationError(f"family {family_id} variant {variant_id} missing requirement")
        verification = _variant_value(
            variant=selected,
            family=family,
            manifest_family=manifest_family,
            variant_id=variant_id,
            key="verification_commands",
        )
        if not isinstance(verification, list) or not verification:
            raise RotationError(
                f"family {family_id} variant {variant_id} missing verification_commands"
            )
        artifacts = _variant_value(
            variant=selected,
            family=family,
            manifest_family=manifest_family,
            variant_id=variant_id,
            key="required_artifacts",
            default=[f"target/release-evidence/{task_id}.json"],
        )
        if not isinstance(artifacts, list) or not artifacts:
            raise RotationError(
                f"family {family_id} variant {variant_id} missing required_artifacts"
            )
        thresholds = _variant_value(
            variant=selected,
            family=family,
            manifest_family=manifest_family,
            variant_id=variant_id,
            key="thresholds",
            default={"p0_regressions": 0, "test_delta_min": 0, "evidence_complete": 1},
        )
        if not isinstance(thresholds, dict) or not thresholds:
            raise RotationError(f"family {family_id} variant {variant_id} missing thresholds")

        task: dict[str, Any] = {
            "id": task_id,
            "category": family["category"],
            "title": family["title"],
            "requirement": requirement,
            "verification_commands": verification,
            "required_artifacts": artifacts,
            "thresholds": thresholds,
            "family_id": family_id,
            "variant_id_hash": sha256_text(variant_id)[:12],
        }
        # Optional runnable fields are copied only when the private manifest
        # supplies them; the redacted report never exposes their values.
        for key in (
            "executor_command",
            "executor_receipt",
            "verifier",
            "verified_model",
            "verified_effort",
            "baseline_test_count",
            "candidate_test_count",
            "deleted_test_files",
            "baseline_thresholds",
            "candidate_thresholds",
            "used_mock_for_e2e",
            "executor_self_approved",
            "p0_regressions",
            "artifact_paths",
            "verifier_command",
            "verifier_decision",
            "setup_mutation",
            "expected_contains",
            "forbidden_changed_files",
            "allowed_changed_files",
            "tracked_test_files",
        ):
            value = _variant_value(
                variant=selected,
                family=family,
                manifest_family=manifest_family,
                variant_id=variant_id,
                key=key,
            )
            if value is not None:
                task[key] = value
        suite_tasks.append(task)
        task_summaries.append(
            {
                "task_id_hash": sha256_text(task_id)[:16],
                "category": family["category"],
                "family_id": family_id,
                "variant_id_hash": sha256_text(variant_id)[:16],
            }
        )

    category_counts: dict[str, int] = {}
    for task in suite_tasks:
        category_counts[task["category"]] = category_counts.get(task["category"], 0) + 1
    if category_counts != contract["required_categories"]:
        raise RotationError(
            "rotated suite categories do not match required_categories: "
            + json.dumps(category_counts, sort_keys=True)
        )
    if len(suite_tasks) < contract["holdout_policy"]["minimum_tasks_per_round"]:
        raise RotationError("rotated suite has fewer than the required minimum tasks")

    suite = {
        "schema_version": 1,
        "suite_id": f"{contract['contract_id']}-{round_id}",
        "suite_version": contract["contract_version"],
        "visibility": "rotating",
        "description": "Rotated hidden holdout suite generated from an external manifest.",
        "rotation": {
            "policy": contract["holdout_policy"]["rotation_cadence"],
            "contract_id": contract["contract_id"],
            "round_id": round_id,
            "manifest_sha256": manifest_sha256,
            "round_hash": round_hash,
        },
        "tasks": suite_tasks,
    }
    report = {
        "schema_version": 1,
        "contract_id": contract["contract_id"],
        "contract_version": contract["contract_version"],
        "round_id": round_id,
        "round_hash": round_hash,
        "manifest_sha256": manifest_sha256,
        "selected_variant_count": len(task_summaries),
        "category_counts": category_counts,
        "tasks": task_summaries,
        "redaction": {
            "contains_prompts": False,
            "contains_reference_patches": False,
            "contains_verifier_commands": False,
            "contains_private_paths": False,
            "contains_private_manifest": False,
        },
    }
    return suite, report


def rotate_from_files(
    *,
    manifest_path: pathlib.Path,
    contract_path: pathlib.Path,
    round_id: str,
    seed: str | None = None,
    variant_index: int | None = None,
) -> tuple[dict[str, Any], dict[str, Any]]:
    resolved_manifest = manifest_path.resolve()
    if _is_within(resolved_manifest, REPO_ROOT):
        raise RotationError(
            "private manifest must live outside the repository; refusing in-repo hidden assets"
        )
    contract = agent_eval.load_rotation_contract(contract_path)
    raw_bytes = resolved_manifest.read_bytes()
    manifest = json.loads(raw_bytes.decode("utf-8-sig"))
    if not isinstance(manifest, dict):
        raise RotationError("private manifest root must be an object")
    return build_round(
        round_id=round_id,
        contract=contract,
        manifest=manifest,
        seed=seed,
        variant_index=variant_index,
        manifest_sha256=sha256_bytes(raw_bytes),
    )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=pathlib.Path, required=True)
    parser.add_argument("--contract", type=pathlib.Path, default=DEFAULT_CONTRACT)
    parser.add_argument("--round", required=True, dest="round_id")
    parser.add_argument("--seed")
    parser.add_argument("--variant-index", type=int)
    parser.add_argument("--suite-out", type=pathlib.Path)
    parser.add_argument("--report-out", type=pathlib.Path)
    args = parser.parse_args(argv)
    try:
        suite, report = rotate_from_files(
            manifest_path=args.manifest,
            contract_path=args.contract,
            round_id=args.round_id,
            seed=args.seed,
            variant_index=args.variant_index,
        )
        if args.suite_out:
            args.suite_out.parent.mkdir(parents=True, exist_ok=True)
            args.suite_out.write_text(
                json.dumps(suite, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
            )
        rendered = json.dumps(report, ensure_ascii=False, indent=2) + "\n"
        if args.report_out:
            args.report_out.parent.mkdir(parents=True, exist_ok=True)
            args.report_out.write_text(rendered, encoding="utf-8")
        print(rendered, end="")
        return 0
    except (RotationError, agent_eval.SuiteError, OSError, ValueError) as exc:
        print(json.dumps({"status": "error", "error": str(exc)}, ensure_ascii=False), file=sys.stderr)
        return 2


if __name__ == "__main__":
    agent_eval._configure_stdio_utf8()
    raise SystemExit(main())
