"""Stage only a complete, source-bound set of release assets. Python 3.11+."""

import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tomllib

ANDROID = "android-arm64"
DESKTOP = ("windows-x86_64", "macos-arm64", "macos-x86_64", "linux-x86_64")
LICENSES = ("LICENSE-MIT", "LICENSE-APACHE", "THIRD_PARTY_NOTICES.txt")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def check_source(tag, commit):
    require(re.fullmatch(r"v\d+\.\d+\.\d+", tag), "invalid tag")
    require(re.fullmatch("[0-9a-f]{40}", commit), "invalid commit")
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    require(head == commit, "unexpected checkout")
    cargo = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8"))
    require(cargo["workspace"]["package"]["version"] == tag[1:], "Cargo version mismatch")


def check_android_version(tag):
    gradle = Path("apps/android/app/build.gradle.kts").read_text(encoding="utf-8")
    codes = re.findall(r"^\s*versionCode\s*=\s*(\d+)\s*$", gradle, re.M)
    names = re.findall(r'^\s*versionName\s*=\s*"([^"]+)"\s*$', gradle, re.M)
    require(names == [tag[1:]], "Gradle versionName must match the release tag")
    previous = os.environ.get("ANDROID_PREVIOUS_VERSION_CODE", "")
    require(previous.isdecimal(), "expected a reviewed previous Android version code")
    require(len(codes) == 1 and int(previous) < int(codes[0]) <= 2100000000,
            "Android versionCode must increase")
    rn_app_json = Path("apps/mobile-rn/app.json")
    if rn_app_json.is_file():
        expo = json.loads(rn_app_json.read_text(encoding="utf-8")).get("expo", {})
        rn_version = expo.get("version")
        rn_code = expo.get("android", {}).get("versionCode")
        require(rn_version == tag[1:], "Mobile RN app.json version must match the release tag")
        require(isinstance(rn_code, int) and not isinstance(rn_code, bool) and str(rn_code) == codes[0],
                "Mobile RN app.json android.versionCode must match Gradle versionCode")
    return codes[0]


def signing_config():
    for key in ("ANDROID_KEYSTORE_BASE64", "ANDROID_KEYSTORE_PASSWORD",
                "ANDROID_KEY_ALIAS", "ANDROID_KEY_PASSWORD"):
        require(os.environ.get(key, "").strip(), f"missing {key}")
    require(re.fullmatch("[a-fA-F0-9]{64}", os.environ.get("ANDROID_CERT_SHA256", "")),
            "missing or invalid certificate pin")


def verify_android(apk, tag):
    tools = Path(os.environ["ANDROID_HOME"]) / "build-tools" / "35.0.0"
    pin = os.environ["ANDROID_CERT_SHA256"].strip().lower()
    require(re.fullmatch("[a-f0-9]{64}", pin), "expected one SHA-256 certificate fingerprint")
    report = subprocess.check_output(
        [tools / "apksigner", "verify", "--verbose", "--print-certs", apk], text=True
    )
    signers = re.findall(r"^Signer #\d+ certificate SHA-256 digest: (\S+)$", report, re.M)
    require([s.lower() for s in signers] == [pin], "unexpected APK signing certificate")
    info = subprocess.check_output([tools / "aapt", "dump", "badging", apk], text=True)
    package = re.search(r"^package: name='([^']+)' versionCode='(\d+)' versionName='([^']+)'", info, re.M)
    code = check_android_version(tag)
    require(package and package.groups() == ("com.aetherdesk", code, tag[1:]),
            "APK package, version code or version name mismatch")
    require("application-debuggable" not in info, "debuggable APK")
    subprocess.run([tools / "zipalign", "-c", "-P", "16", "4", apk], check=True)


def filenames(tag, target):
    base = f"AetherDesk-{tag}-{target}"
    archive = base + (".apk" if target == ANDROID else ".tar.gz")
    installer = archive
    if target == "windows-x86_64":
        installer = base + "-setup.exe"
    elif target.startswith("macos-"):
        installer = base + ".dmg"
    return archive, installer, base + "-third-party-notices.txt"


def inventory(directory, target, tag, commit):
    require(target in (*DESKTOP, ANDROID), "invalid target")
    files = sorted(set(filenames(tag, target)))
    for name in files:
        path = directory / name
        require(path.is_file() and not path.is_symlink() and path.stat().st_size, f"missing {name}")
    if target == ANDROID:
        verify_android(directory / filenames(tag, target)[0], tag)
    return {"tag": tag, "commit": commit, "target": target,
            "sha256": {name: digest(directory / name) for name in files}}


def write_new(path, data):
    with path.open("x", encoding="utf-8", newline="\n") as f:
        f.write(data)


def assemble(root, output, tag, commit, repo, android):
    targets = (*DESKTOP, ANDROID) if android else DESKTOP
    require({p.name for p in root.iterdir()} == {f"aether-desk-{t}" for t in targets},
            "unexpected or missing platform artifact")
    output.mkdir()
    assets = {}
    base = f"https://github.com/{repo}/releases"
    for target in targets:
        directory = root / f"aether-desk-{target}"
        receipt = json.loads((directory / "receipt.json").read_text(encoding="utf-8"))
        expected = inventory(directory, target, tag, commit)
        require(receipt == expected, f"source or digest mismatch for {target}")
        require({p.name for p in directory.iterdir()} == set(expected["sha256"]) | {"receipt.json"},
                f"unexpected files for {target}")
        for name, sha in expected["sha256"].items():
            shutil.copyfile(directory / name, output / name)
            require(digest(output / name) == sha, f"copy mismatch for {name}")
        archive, installer, _ = filenames(tag, target)
        assets[target] = {}
        for key, name in (("archive", archive), ("installer", installer)):
            assets[target].update({
                f"{key}_name": name,
                f"{key}_url": f"{base}/download/{tag}/{name}",
                f"{key}_sha256": expected["sha256"][name],
            })
    for name in LICENSES:
        shutil.copyfile(name, output / name)
    manifest = {"version": tag[1:], "tag": tag, "commit": commit,
                "published_at": os.environ["SOURCE_DATE"], "notes_url": f"{base}/tag/{tag}",
                "assets": assets}
    write_new(output / "latest.json", json.dumps(manifest, indent=2) + "\n")
    sums = "".join(f"{digest(p)}  {p.name}\n" for p in sorted(output.iterdir()))
    write_new(output / "SHA256SUMS.txt", sums)


if __name__ == "__main__":
    tag, commit = os.environ["TAG"], os.environ["GITHUB_SHA"]
    check_source(tag, commit)
    match sys.argv[1:]:
        case ["check"]:
            pass
        case ["android-version"]:
            check_android_version(tag)
        case ["signing"]:
            signing_config()
        case ["record", target]:
            receipt = inventory(Path("dist"), target, tag, commit)
            write_new(Path("dist/receipt.json"), json.dumps(receipt) + "\n")
        case ["assemble", mode] if mode in ("desktop", "all"):
            assemble(Path("incoming"), Path("release-assets"), tag, commit,
                     os.environ["GITHUB_REPOSITORY"], mode == "all")
        case _:
            sys.exit("expected check, record TARGET or assemble desktop|all")
