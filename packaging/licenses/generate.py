"""Append licenses from the locked runtime dependency graph to the distribution notices."""

import argparse
import json
import pathlib
import re
import subprocess
import sys


def generate(target):
    root = pathlib.Path(__file__).resolve().parents[2]
    command = [
        "cargo", "about", "generate", "--workspace", "--locked", "--fail",
        "--target", target, "--config", str(pathlib.Path(__file__).with_name("about.toml")),
        "--format", "json",
    ]
    report = json.loads(subprocess.check_output(command, cwd=root, encoding="utf-8"))
    distributions = [item["package"] for item in report["crates"] if item["package"]["source"]]
    print((root / "THIRD_PARTY_NOTICES.txt").read_text(encoding="utf-8").rstrip())
    print(f"\nRust dependency licenses ({target})\n")
    covered = set()
    for license_text in report["licenses"]:
        packages = {
            (entry["crate"]["name"], entry["crate"]["version"], entry["crate"]["id"])
            for entry in license_text["used_by"] if entry["crate"]["source"]
        }
        if not packages:
            continue
        print(f'\n{license_text["id"]} - {license_text["name"]}')
        for name, version, crate_id in sorted(packages):
            covered.add(crate_id)
            if license_text["id"] == "MPL-2.0":
                print(f"  {name} {version} · source: https://crates.io/crates/{name}/{version}")
            else:
                print(f"  {name} {version}")
        print("\n" + license_text["text"].strip())
    if not distributions or any(package["id"] not in covered for package in distributions):
        raise SystemExit("Third-party license report did not cover every resolved registry dependency.")
    for package in sorted(distributions, key=lambda item: (item["name"], item["version"])):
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
    generate(parser.parse_args().target)
