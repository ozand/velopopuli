"""Build Tauri's Stable manifest from the artifacts staged for GitHub Releases."""

import argparse
import base64
import json
import os
import re
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory
from urllib.parse import quote


ARTIFACTS = {
    "VeloPopuli_*_x64_en-US.msi": ("windows-x86_64-msi",),
    "VeloPopuli_*_x64-setup.exe": ("windows-x86_64-nsis",),
    "VeloPopuli_*_amd64.AppImage": ("linux-x86_64-appimage",),
    "VeloPopuli.app.tar.gz": ("darwin-x86_64-app", "darwin-aarch64-app"),
}


def manifest(directory, repo, tag, notes, public_key):
    if not re.fullmatch(r"v(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", tag):
        raise ValueError(f"{tag} is not a Stable version tag")

    platforms = {}
    version = tag[1:]
    download = f"https://github.com/{repo}/releases/download/{tag}"
    with TemporaryDirectory() as work:
        key_path = Path(work) / "updater.pub"
        key_path.write_bytes(base64.b64decode(public_key.strip(), validate=True))
        verification_sig = Path(work) / "artifact.minisig"
        for pattern, targets in ARTIFACTS.items():
            file = directory / pattern.replace("*", version)
            if not file.is_file() or file.stat().st_size == 0:
                raise ValueError(f"Missing update artifact {file.name}")
            signature_path = file.with_name(file.name + ".sig")
            signature = signature_path.read_text(encoding="ascii").strip()
            decoded = base64.b64decode(signature, validate=True)
            if not decoded:
                raise ValueError(f"Invalid updater signature in {signature_path.name}")
            verification_sig.write_bytes(decoded)
            subprocess.run(
                ["minisign", "-Vm", str(file), "-p", str(key_path), "-x", str(verification_sig)],
                check=True,
                stdout=subprocess.DEVNULL,
            )
            # The installer signature covers the trusted comment, including the version.
            comment = decoded.decode("utf-8").splitlines()[2].removeprefix("trusted comment: ")
            if f"version:{version}" not in comment.split("\t"):
                raise ValueError(f"{signature_path.name} is not signed for version {version}")
            for platform in targets:
                platforms[platform] = {
                    "url": f"{download}/{quote(file.name)}",
                    "signature": signature,
                }

    # Keep the offer focused on the changes, without the install instructions.
    changes = re.search(r"^## What's new[^\n]*\n(.*?)(?=^## |\Z)", notes, re.M | re.S)
    return {
        "version": version,
        "notes": changes[1].strip() if changes else "",
        "platforms": platforms,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("repo")
    parser.add_argument("tag")
    parser.add_argument("notes", type=Path)
    args = parser.parse_args()
    result = manifest(args.directory, args.repo, args.tag, args.notes.read_text(encoding="utf-8"), os.environ["VP_UPDATER_PUBLIC_KEY"])
    (args.directory / "latest.json").write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
