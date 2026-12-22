"""Append licenses from the locked runtime dependency graph to the distribution notices."""

import argparse
import json
import pathlib
import re
import subprocess
import sys


def generate(target, desktop=False):
    root = pathlib.Path(__file__).resolve().parents[2]
    command = [
        "cargo", "about", "generate", "--workspace", "--locked", "--fail",
        "--target", target, "--config", str(pathlib.Path(__file__).with_name("about.toml")),
        "--format", "json",
    ]
    # The Tauri binary has its own lockfile outside the host/viewer workspace.
    workspaces = [root]
    if desktop:
        workspaces.append(root / "apps" / "desktop-tauri")
    distributions = {}
    licenses = {}
    for workspace in workspaces:
        report = json.loads(subprocess.check_output(command, cwd=workspace, encoding="utf-8"))
        external = {item["package"]["id"]: item["package"] for item in report["crates"]
                    if item["package"]["source"]}
        if not external:
            raise SystemExit("Missing registry dependencies in " + workspace.name)
        distributions.update(external)
        for entry in report["licenses"]:
            group = licenses.setdefault((entry["id"], entry["name"], entry["text"]), set())
            group.update((item["crate"]["name"], item["crate"]["version"], item["crate"]["id"])
                         for item in entry["used_by"] if item["crate"]["source"])
    print((root / "THIRD_PARTY_NOTICES.txt").read_text(encoding="utf-8").rstrip())
    print(f"\nRust dependency licenses ({target})\n")
    covered = set()
    for (license_id, license_name, text), packages in licenses.items():
        if not packages:
            continue
        print(f'\n{license_id} - {license_name}')
        for name, version, crate_id in sorted(packages):
            covered.add(crate_id)
            if license_id == "MPL-2.0":
                print(f"  {name} {version} · source: https://crates.io/crates/{name}/{version}")
            else:
                print(f"  {name} {version}")
        print("\n" + text.strip())
    if distributions.keys() - covered:
        raise SystemExit("Third-party license report did not cover every resolved registry dependency.")
    for package in sorted(distributions.values(), key=lambda item: (item["name"], item["version"])):
        directory = pathlib.Path(package["manifest_path"]).parent
        for notice in sorted(directory.iterdir()):
            if notice.is_file() and re.fullmatch(
                r"(NOTICE|COPYRIGHT|ATTRIBUTION)([._-].*)?", notice.name, re.IGNORECASE
            ):
                print(f'\n{package["name"]} {package["version"]} ({notice.name})\n')
                print(notice.read_text(encoding="utf-8").strip())


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8", newline="\n")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target")
    parser.add_argument("--desktop", action="store_true", help="Include the Tauri workspace")
    args = parser.parse_args()
    generate(args.target, args.desktop)
