#!/usr/bin/env bash
# Builds the Linux program and its AppImage reproducibly. See
# docs/reproducible-builds.md.
#
# Usage: scripts/build-release-linux.sh [--jobs <number>]
#
# - --jobs: the number of parallel jobs of Cargo. It does not change the
#   results. The default is the number of processors.
#
# The build runs in a container of the image of
# scripts/linux-release/Dockerfile, with the versions of linux-toolchain.json
# and rust-toolchain.toml. It uses only the files of the commit. Writes into
# target/linux-release:
# - sam-desktop-companion-x86_64.AppImage
# - sam-desktop-companion-linux-build.json: the build manifest
# - sam-desktop-companion: the program file in the AppImage
#
# target/linux-build contains the files of the commit, the Cargo folder and the
# target folder of the container.
#
# Environment:
# - SAM_DEFAULT_BASE_URL, SAM_DEFAULT_AUTH_URL, SAM_DEFAULT_API_URL (necessary):
#   the default addresses of SAM, of its authentication service and of its API
#   service. The manifest contains only their SHA-256.
#
# Needs Git, Docker and Python 3.

set -euo pipefail

readonly documentation="See docs/reproducible-builds.md."

fail() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

usage() {
    echo "Usage: scripts/build-release-linux.sh [--jobs <number>]"
}

jobs=""
while (($# > 0)); do
    case "$1" in
        --jobs)
            (($# >= 2)) || fail "--jobs needs a number."
            jobs="$2"
            shift 2
            ;;
        --help | -h)
            usage
            exit 0
            ;;
        *)
            usage >&2
            fail "The argument '$1' is not known."
            ;;
    esac
done
[[ -z $jobs || $jobs =~ ^[1-9][0-9]*$ ]] || fail "--jobs needs a number."

repository_root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"
cd -- "$repository_root"

for tool in git docker python3; do
    command -v "$tool" >/dev/null || fail "The build needs $tool. $documentation"
done

# The default addresses of SAM

for name in SAM_DEFAULT_BASE_URL SAM_DEFAULT_AUTH_URL SAM_DEFAULT_API_URL; do
    if [[ -z ${!name-} ]]; then
        fail "Set the environment variable $name. $documentation"
    fi
    if [[ ${!name} =~ [[:space:]] ]]; then
        fail "$name contains a space or a line end."
    fi
    export "${name?}"
done

# The source

changes="$(git status --porcelain --untracked-files=all)"
if [[ -n $changes ]]; then
    fail "The working tree has changes or files that are not in Git:"$'\n'"$changes"
fi
commit="$(git rev-parse HEAD)"
# The time of the commit is the time of each file in the AppImage
source_date_epoch="$(git log -1 --format=%ct HEAD)"

# The container gets only the environment variables that this script names.
# Thus RUSTFLAGS, CC and the other build variables of this computer have no
# effect.

# The pinned versions: one line for each value, in the order of the names
pin_names=(image debian_snapshot appimagetool_version appimagetool_sha256 appimage_runtime_version appimage_runtime_sha256)
mapfile -t pin_values < <(python3 -I -c '
import json, re, sys
with open(sys.argv[1], encoding="utf-8") as file:
    pin = json.load(file)
for name in sys.argv[2:]:
    value = pin.get(name)
    if not isinstance(value, str) or not re.fullmatch(r"[0-9A-Za-z._:/@+-]+", value):
        sys.exit(f"linux-toolchain.json: {name} is missing or not valid")
    print(value)
' linux-toolchain.json "${pin_names[@]}")
((${#pin_values[@]} == ${#pin_names[@]})) || fail "linux-toolchain.json is not valid."
image="${pin_values[0]}"
[[ $image =~ @sha256:[0-9a-f]{64}$ ]] || fail "linux-toolchain.json: the image has no digest."

# The image of the build. Its name has a hash of its inputs, thus a change of
# the pins makes a new image.
image_hash="$(cat linux-toolchain.json scripts/linux-release/Dockerfile | sha256sum)"
image_tag="sam-desktop-companion-linux-build:${image_hash:0:16}"
docker build --tag "$image_tag" \
    --build-arg "BASE_IMAGE=$image" \
    --build-arg "DEBIAN_SNAPSHOT=${pin_values[1]}" \
    --build-arg "APPIMAGETOOL_VERSION=${pin_values[2]}" \
    --build-arg "APPIMAGETOOL_SHA256=${pin_values[3]}" \
    --build-arg "APPIMAGE_RUNTIME_VERSION=${pin_values[4]}" \
    --build-arg "APPIMAGE_RUNTIME_SHA256=${pin_values[5]}" \
    - <scripts/linux-release/Dockerfile

# The folders. Only the files of the commit go into the container. The files
# get the current time, thus Cargo always builds the packages of the
# workspace again.
work_folder="$repository_root/target/linux-build"
output_folder="$repository_root/target/linux-release"
rm -rf -- "$work_folder/source" "$output_folder"
mkdir -p -- "$work_folder/source" "$work_folder/cargo-home" "$work_folder/target" "$output_folder"
git archive --format=tar "$commit" | tar --extract --touch --directory="$work_folder/source"

run_in_container() {
    docker run --rm \
        --user "$(id -u):$(id -g)" \
        --cap-drop ALL \
        --security-opt no-new-privileges \
        --volume "$work_folder/source:/work/source:ro" \
        --volume "$work_folder/cargo-home:/work/cargo-home" \
        --volume "$work_folder/target:/work/target" \
        --volume "$output_folder:/work/output" \
        "$@"
}

run_in_container "$image_tag" bash /work/source/scripts/linux-release/build-in-container.sh fetch

# The build has no network. The addresses of SAM come from the environment, thus
# they are not in the command line.
run_in_container --network none \
    --env SAM_DEFAULT_BASE_URL \
    --env SAM_DEFAULT_AUTH_URL \
    --env SAM_DEFAULT_API_URL \
    --env "SOURCE_DATE_EPOCH=$source_date_epoch" \
    --env "BUILD_JOBS=$jobs" \
    --env "PIN_APPIMAGETOOL_SHA256=${pin_values[3]}" \
    --env "PIN_APPIMAGE_RUNTIME_SHA256=${pin_values[5]}" \
    "$image_tag" bash /work/source/scripts/linux-release/build-in-container.sh build

# The build manifest: the values of the build in the container, the commit
# and the pins. The files of the commit, because the working tree can change
# during the build.
python3 -I "$work_folder/source/scripts/linux-release/write-build-manifest.py" \
    "$output_folder/build-values.txt" "$work_folder/source/linux-toolchain.json" "$commit" \
    "$output_folder/sam-desktop-companion-linux-build.json"
rm -- "$output_folder/build-values.txt"

echo "AppImage: $output_folder/sam-desktop-companion-x86_64.AppImage"
echo "Manifest: $output_folder/sam-desktop-companion-linux-build.json"
