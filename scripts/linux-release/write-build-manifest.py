"""Writes the build manifest of the Linux build. scripts/build-release-linux.sh
starts this script after the build in the container. See
docs/reproducible-builds.md.

Usage: python3 -I write-build-manifest.py <build values> <linux-toolchain.json> <commit> <manifest>

- <build values>: build-values.txt of build-in-container.sh, one line
  name=value for each value of the build
- The manifest also gets the commit and the pins of linux-toolchain.json.
"""

import json
import re
import sys

# The fields of the manifest, in their order
FIELDS = (
    "program",
    "sha256",
    "program_file",
    "program_file_sha256",
    "commit",
    "target",
    "profile",
    "rustc",
    "cargo",
    "c_compiler",
    "minimum_glibc",
    "image",
    "debian_snapshot",
    "appimagetool",
    "appimagetool_sha256",
    "appimage_runtime",
    "appimage_runtime_sha256",
    "sam_default_base_url_sha256",
    "sam_default_auth_url_sha256",
    "sam_default_api_url_sha256",
)

# The fields from linux-toolchain.json, with their keys in that file
PIN_FIELDS = {
    "image": "image",
    "debian_snapshot": "debian_snapshot",
    "appimagetool": "appimagetool_version",
    "appimagetool_sha256": "appimagetool_sha256",
    "appimage_runtime": "appimage_runtime_version",
    "appimage_runtime_sha256": "appimage_runtime_sha256",
}

BUILD_VALUE_FIELDS = frozenset(FIELDS) - frozenset(PIN_FIELDS) - {"commit"}

# The values are names, versions and hashes
CONTROL_CHARACTER = re.compile(r"[\x00-\x1f\x7f]")


def checked_value(name: str, value: object) -> str:
    if not isinstance(value, str) or CONTROL_CHARACTER.search(value):
        sys.exit(f"The value of {name} is not valid.")
    return value


def read_build_values(path: str) -> dict[str, str]:
    # Without the translation of the line ends: a carriage return is an error
    with open(path, encoding="utf-8", newline="") as file:
        text = file.read()
    if not text.endswith("\n"):
        sys.exit(f"{path} does not end with a line end.")

    values = {}
    for line in text[:-1].split("\n"):
        name, separator, value = line.partition("=")
        if not separator or name not in BUILD_VALUE_FIELDS or name in values:
            sys.exit(f"{path} has a line that is not valid: {line!r}")
        values[name] = checked_value(name, value)
    missing = BUILD_VALUE_FIELDS - values.keys()
    if missing:
        sys.exit(f"{path} has no value for {', '.join(sorted(missing))}.")
    return values


def read_pins(path: str) -> dict[str, str]:
    with open(path, encoding="utf-8") as file:
        pins = json.load(file)
    return {field: checked_value(key, pins.get(key)) for field, key in PIN_FIELDS.items()}


def main() -> None:
    if len(sys.argv) != 5:
        sys.exit("Usage: write-build-manifest.py <build values> <linux-toolchain.json> <commit> <manifest>")
    build_values_path, pins_path, commit, manifest_path = sys.argv[1:]
    if not re.fullmatch(r"[0-9a-f]{40,64}", commit):
        sys.exit(f"'{commit}' is not a commit.")

    values = read_build_values(build_values_path) | read_pins(pins_path) | {"commit": commit}
    manifest = {name: values[name] for name in FIELDS}
    with open(manifest_path, "w", encoding="utf-8", newline="\n") as file:
        file.write(json.dumps(manifest, indent=2) + "\n")


if __name__ == "__main__":
    main()
