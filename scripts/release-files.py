"""Prepares the files of a release, for .github/workflows/release.yml.

    release-files.py --write-config FILE      Tauri settings for a build with signed
                                              updates; the public key comes from $PUBKEY
    release-files.py --version V --repo OWNER/NAME --from target/release --to DIR [--signed]
                                              the files to publish, with their checksums,
                                              and with --signed the latest.json that
                                              installed copies ask for
    release-files.py --self-test
"""

import argparse
import base64
import binascii
import datetime
import hashlib
import json
import os
import pathlib
import shutil
import sys
import tempfile


def key_id(text, what):
    """The key a Tauri public key or signature belongs to. Both are a minisign file in
    Base64, whose second line holds an algorithm (2 bytes), the key's id (8) and the rest."""
    try:
        lines = base64.b64decode(text.strip(), validate=True).decode().splitlines()
        return base64.b64decode(lines[1], validate=True)[2:10]
    except (binascii.Error, UnicodeDecodeError, IndexError):
        sys.exit(f"The {what} is not one that `tauri signer generate` makes.")


def public_key():
    key = os.environ.get("PUBKEY", "").strip()
    key_id(key, "public key in TAURI_UPDATER_PUBKEY")
    return key


def write_config(path):
    path.parent.mkdir(parents=True, exist_ok=True)
    config = {
        "bundle": {"createUpdaterArtifacts": True},
        "plugins": {"updater": {"pubkey": public_key()}},
    }
    path.write_text(json.dumps(config, indent=2), encoding="utf-8")


def only(folder, pattern):
    """The one file that matches; leftovers of another version must not slip in."""
    found = sorted(folder.glob(pattern))
    if len(found) != 1:
        sys.exit(f"Expected one {pattern} in {folder}, found {len(found)}.")
    return found[0]


def collect(version, repo, source, target, signed):
    if target.exists() and any(target.iterdir()):
        sys.exit(f"{target} is not empty.")
    target.mkdir(parents=True, exist_ok=True)
    installer = only(source / "bundle" / "nsis", f"*_{version}_x64-setup.exe")
    shutil.copy2(installer, target)
    # Pre-releases have no MSI.
    if "-" not in version:
        shutil.copy2(only(source / "bundle" / "msi", f"*_{version}_x64_*.msi"), target)
    shutil.copy2(source / "dropwheel.exe", target / f"Dropwheel_{version}_x64-portable.exe")

    sums = [f"{hashlib.sha256(f.read_bytes()).hexdigest()}  {f.name}" for f in sorted(target.iterdir())]
    (target / "SHA256SUMS.txt").write_text("\n".join(sums) + "\n", encoding="utf-8", newline="\n")

    if signed:
        signature = pathlib.Path(f"{installer}.sig").read_text(encoding="utf-8").strip()
        # Installed copies would refuse an update signed with any other key.
        if key_id(signature, "signature") != key_id(public_key(), "public key"):
            sys.exit("TAURI_SIGNING_PRIVATE_KEY and TAURI_UPDATER_PUBKEY are not a pair.")
        page = f"https://github.com/{repo}/releases"
        latest = {
            "version": version,
            "notes": f"{page}/tag/v{version}",
            "pub_date": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
            "platforms": {
                "windows-x86_64": {
                    "signature": signature,
                    "url": f"{page}/download/v{version}/{installer.name}",
                }
            },
        }
        (target / "latest.json").write_text(json.dumps(latest, indent=2) + "\n", encoding="utf-8")
    for file in sorted(target.iterdir()):
        print(f"{file.stat().st_size:>12,}  {file.name}")


def self_test():
    def minisign(key, extra):
        line = base64.b64encode(b"Ed" + key + extra).decode()
        return base64.b64encode(f"untrusted comment: x\n{line}\n".encode()).decode()

    def refuses(call):
        try:
            call()
        except SystemExit:
            return True
        return False

    ours, other = b"A" * 8, b"B" * 8
    with tempfile.TemporaryDirectory() as name:
        root = pathlib.Path(name)
        source = root / "release"
        for file in [
            "dropwheel.exe",
            "bundle/nsis/Dropwheel_1.2.3_x64-setup.exe",
            "bundle/msi/Dropwheel_1.2.3_x64_en-US.msi",
        ]:
            path = source / file
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(file.encode())
        sig = source / "bundle/nsis/Dropwheel_1.2.3_x64-setup.exe.sig"
        sig.write_text(minisign(ours, b"s" * 64))

        os.environ["PUBKEY"] = minisign(ours, b"k" * 32)
        out = root / "out"
        collect("1.2.3", "me/app", source, out, True)
        assert sorted(f.name for f in out.iterdir()) == [
            "Dropwheel_1.2.3_x64-portable.exe",
            "Dropwheel_1.2.3_x64-setup.exe",
            "Dropwheel_1.2.3_x64_en-US.msi",
            "SHA256SUMS.txt",
            "latest.json",
        ]
        latest = json.loads((out / "latest.json").read_text())
        entry = latest["platforms"]["windows-x86_64"]
        assert latest["version"] == "1.2.3"
        assert entry["signature"] == sig.read_text()
        assert entry["url"] == "https://github.com/me/app/releases/download/v1.2.3/Dropwheel_1.2.3_x64-setup.exe"
        assert len((out / "SHA256SUMS.txt").read_text().splitlines()) == 3

        collect("1.2.3", "me/app", source, root / "unsigned", False)
        assert not (root / "unsigned" / "latest.json").exists()
        assert refuses(lambda: collect("9.9.9", "me/app", source, root / "wrong-version", False))
        assert refuses(lambda: collect("1.2.3", "me/app", source, out, False))

        os.environ["PUBKEY"] = minisign(other, b"k" * 32)
        assert refuses(lambda: collect("1.2.3", "me/app", source, root / "wrong-key", True))
        os.environ["PUBKEY"] = "nonsense"
        assert refuses(public_key)
    print("ok")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--write-config", type=pathlib.Path)
    parser.add_argument("--version")
    parser.add_argument("--repo")
    parser.add_argument("--from", dest="source", type=pathlib.Path)
    parser.add_argument("--to", dest="target", type=pathlib.Path)
    parser.add_argument("--signed", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        self_test()
    elif args.write_config:
        write_config(args.write_config)
    elif args.version and args.repo and args.source and args.target:
        collect(args.version, args.repo, args.source, args.target, args.signed)
    else:
        parser.error("nothing to do")


main()
