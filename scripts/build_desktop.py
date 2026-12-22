"""Build the embedded Tauri UI and both CLIs into the same packaging directory."""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = "apps/desktop-tauri/Cargo.toml"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release", action="store_true")
    parser.add_argument("--target", help="Rust target triple")
    parser.add_argument("--target-dir", type=Path, default=ROOT / "target")
    parser.add_argument("--offline", action="store_true")
    args = parser.parse_args()
    pnpm = shutil.which("pnpm")
    if not pnpm:
        parser.error("Install pnpm using the version in package.json")
    flags = ["--locked", "--target-dir", str(args.target_dir.resolve())]
    if args.release:
        flags.append("--release")
    if args.target:
        flags.extend(["--target", args.target])
    offline = ["--offline"] if args.offline else []
    subprocess.run([pnpm, "install", "--frozen-lockfile", *offline], cwd=ROOT, check=True)
    subprocess.run([pnpm, "exec", "turbo", "run", "build",
                    "--filter=@aetherdesk/web-desktop..."], cwd=ROOT, check=True)
    cargo = ["cargo", "build", *flags, *offline]
    subprocess.run([*cargo, "-p", "aether-host", "-p", "aether-viewer"], cwd=ROOT, check=True)
    # Stage the exact executable Cargo just produced. Never pick up an older
    # AetherDesk binary left by a different desktop shell in the target directory.
    built = subprocess.run(
        [*cargo, "--manifest-path", MANIFEST, "--features", "custom-protocol",
         "--message-format=json-render-diagnostics"],
        cwd=ROOT, check=True, stdout=subprocess.PIPE, encoding="utf-8",
    )
    artifacts = [Path(msg["executable"]) for msg in map(json.loads, built.stdout.splitlines())
                 if msg["reason"] == "compiler-artifact" and msg.get("executable")
                 and "bin" in msg["target"]["kind"]]
    if len(artifacts) != 1:
        raise SystemExit("Expected exactly one desktop executable from Cargo")
    binary = artifacts[0]
    dest = binary.with_name("AetherDesk" + binary.suffix)
    if binary != dest:
        shutil.copy2(binary, dest)


if __name__ == "__main__":
    main()
