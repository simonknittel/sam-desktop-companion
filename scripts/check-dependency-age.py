"""Lists the crates of Cargo.lock that are younger than the minimum age.

The rule of AGENTS.md: each version must be 7 days old or older, also each
version that Cargo.lock gets for an indirect dependency. Cargo has no option
for this rule, thus this script checks it with the API of crates.io.

Usage:
    python3 -I scripts/check-dependency-age.py Cargo.lock [--base <old Cargo.lock>] [--minimum-days 7]

With --base, the script checks only the versions that the old lock file does
not contain (for example the base of a pull request). An empty or missing old
lock file checks all versions. The exit code is 1 when a version is too young.
For each such version, the script tells the newest version that is old enough.
Then run: cargo update --package <crate>@<version> --precise <older version>
"""

import argparse
import datetime
import json
import subprocess
import sys
import time
import tomllib
import urllib.parse

USER_AGENT = "sam-desktop-companion-dependency-age-check"

# The crawler policy of crates.io permits one request each second
SECONDS_BETWEEN_REQUESTS = 1

# The maximum number of crates in one request of the crates endpoint
CRATES_PER_REQUEST = 50

REQUEST_TIMEOUT_SECONDS = 30


def read_registry_packages(path):
    try:
        with open(path, "rb") as lock_file:
            lock = tomllib.load(lock_file)
    except (FileNotFoundError, tomllib.TOMLDecodeError):
        return set()

    return {
        (package["name"], package["version"])
        for package in lock.get("package", [])
        if package.get("source", "").startswith("registry+")
    }


def get_json(path):
    """curl and not urllib: urllib tries each IPv6 address until its timeout
    before it tries IPv4, thus a broken IPv6 route (for example in WSL2) makes
    each request take minutes. curl tries IPv4 shortly after IPv6."""
    time.sleep(SECONDS_BETWEEN_REQUESTS)
    result = subprocess.run(
        [
            "curl",
            "--silent",
            "--show-error",
            "--fail",
            "--max-time",
            str(REQUEST_TIMEOUT_SECONDS),
            "--user-agent",
            USER_AGENT,
            f"https://crates.io/api/v1/{path}",
        ],
        capture_output=True,
        check=True,
        text=True,
    )
    return json.loads(result.stdout)


def parse_time(value):
    return datetime.datetime.fromisoformat(value)


def find_recently_updated_crates(names, cutoff):
    """A crate that got no new version after the cutoff has no young version"""
    recently_updated = set()
    sorted_names = sorted(names)
    for start in range(0, len(sorted_names), CRATES_PER_REQUEST):
        chunk = sorted_names[start : start + CRATES_PER_REQUEST]
        query = "&".join(f"ids[]={urllib.parse.quote(name)}" for name in chunk)
        data = get_json(f"crates?{query}&per_page={CRATES_PER_REQUEST}")
        for crate in data["crates"]:
            if parse_time(crate["updated_at"]) > cutoff:
                recently_updated.add(crate["id"])
    return recently_updated


def get_version_core(version):
    """Without the build metadata, which can contain a dash: 1.2.3+spec-1.1.0 -> 1.2.3"""
    return version.split("+")[0]


def get_compatible_prefix(version):
    """The part of a version that Cargo keeps for a caret requirement: 1.2.3 -> 1, 0.2.3 -> 0.2"""
    parts = get_version_core(version).split("-")[0].split(".")
    return parts[0] if parts[0] != "0" else ".".join(parts[:2])


def find_old_enough_version(name, version, cutoff):
    """The newest stable version that is old enough and compatible with the locked version"""
    versions = get_json(
        f"crates/{urllib.parse.quote(name)}/versions?per_page=100&sort=semver"
    )["versions"]
    prefix = get_compatible_prefix(version)
    for entry in versions:
        is_stable = "-" not in get_version_core(entry["num"])
        if (
            is_stable
            and not entry["yanked"]
            and get_compatible_prefix(entry["num"]) == prefix
            and parse_time(entry["created_at"]) <= cutoff
        ):
            return entry["num"]
    return None


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("lock_file")
    parser.add_argument("--base")
    parser.add_argument("--minimum-days", type=int, default=7)
    arguments = parser.parse_args()

    cutoff = datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(
        days=arguments.minimum_days
    )

    packages = read_registry_packages(arguments.lock_file)
    if arguments.base:
        packages -= read_registry_packages(arguments.base)

    if not packages:
        print("No new versions to check.")
        return 0

    recently_updated = find_recently_updated_crates({name for name, _ in packages}, cutoff)
    candidates = sorted(
        (name, version) for name, version in packages if name in recently_updated
    )
    print(
        f"{len(candidates)} of {len(packages)} versions belong to a crate with a new version.",
        file=sys.stderr,
    )

    young = []
    for index, (name, version) in enumerate(candidates, start=1):
        print(f"Checking {index} of {len(candidates)}: {name} {version}", file=sys.stderr)
        crate_version = get_json(f"crates/{urllib.parse.quote(name)}/{urllib.parse.quote(version)}")
        created_at = parse_time(crate_version["version"]["created_at"])
        if created_at > cutoff:
            young.append((name, version, created_at, find_old_enough_version(name, version, cutoff)))

    for name, version, created_at, old_enough in young:
        print(
            f"{name} {version} is from {created_at.date()}. "
            f"Newest version that is old enough: {old_enough or 'none'}"
        )

    if young:
        return 1

    print(f"All {len(packages)} versions are {arguments.minimum_days} days old or older.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
