#!/usr/bin/env python3
"""Writes the release manifest and SHA256SUMS of a release.

The release workflow (.github/workflows/release.yml) signs the release
manifest with minisign. The program reads the manifest to find and to verify
an update (see docs/updates.md). See docs/releasing.md.

Usage:
  python3 -I scripts/write-release-manifest.py --version 0.2.0 \
    --commit <SHA> --output-folder <folder> <file> [<file> ...]

Each file must have the name of a program file of a release. The script
copies nothing: it writes release-manifest.json and SHA256SUMS into the
output folder.
"""

import argparse
import hashlib
import json
import pathlib
import re
import sys

REPOSITORY_URL = "https://github.com/simonknittel/sam-desktop-companion"

# The name of each program file, and the platform of the program that
# downloads it. The names do not change from release to release.
PLATFORMS = {
    "sam-desktop-companion.exe": "windows-x86_64",
    "sam-desktop-companion-x86_64.AppImage": "linux-x86_64",
}

# The program refuses a manifest with a different schema
SCHEMA = 1


def sha256(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as file:
        for block in iter(lambda: file.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--version", required=True)
    parser.add_argument("--commit", required=True)
    parser.add_argument("--output-folder", required=True, type=pathlib.Path)
    parser.add_argument("files", nargs="+", type=pathlib.Path)
    arguments = parser.parse_args()

    if not re.fullmatch(r"(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)", arguments.version):
        print(f"The version {arguments.version!r} is not MAJOR.MINOR.PATCH.", file=sys.stderr)
        return 1
    if not re.fullmatch(r"[0-9a-f]{40}", arguments.commit):
        print("The commit is not a full SHA-1 in lowercase.", file=sys.stderr)
        return 1

    names = [path.name for path in arguments.files]
    if sorted(names) != sorted(PLATFORMS):
        print(f"Give exactly these files: {', '.join(sorted(PLATFORMS))}.", file=sys.stderr)
        return 1

    files = []
    for path in sorted(arguments.files, key=lambda path: PLATFORMS[path.name]):
        files.append(
            {
                "platform": PLATFORMS[path.name],
                "name": path.name,
                "size": path.stat().st_size,
                "sha256": sha256(path),
            }
        )

    manifest = {
        "schema": SCHEMA,
        "version": arguments.version,
        "commit": arguments.commit,
        "notes_url": f"{REPOSITORY_URL}/releases/tag/v{arguments.version}",
        "files": files,
    }

    arguments.output_folder.mkdir(parents=True, exist_ok=True)
    (arguments.output_folder / "release-manifest.json").write_text(
        json.dumps(manifest, indent=2) + "\n", encoding="utf-8", newline="\n"
    )
    # The format of sha256sum, sorted by the file name
    checksums = "".join(f"{file['sha256']}  {file['name']}\n" for file in sorted(files, key=lambda file: file["name"]))
    (arguments.output_folder / "SHA256SUMS").write_text(checksums, encoding="utf-8", newline="\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
