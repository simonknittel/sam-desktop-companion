#!/usr/bin/env bash
# Builds the Linux program and its AppImage in the container of
# scripts/linux-release/Dockerfile. scripts/build-release-linux.sh starts this
# script. Do not start it yourself. See docs/reproducible-builds.md.
#
# Usage: build-in-container.sh fetch|build
#
# - fetch: downloads the dependencies of Cargo.lock into the Cargo folder.
#   This step has the network.
# - build: builds the program and the AppImage without the network, and writes
#   the results.
#
# The folders of the container:
# - /work/source: the files of the commit (read-only)
# - /work/cargo-home: the Cargo folder
# - /work/target: the target folder of Cargo
# - /work/output: the results
#
# Environment of the step build (from scripts/build-release-linux.sh):
# SAM_DEFAULT_BASE_URL, SOURCE_DATE_EPOCH, BUILD_COMMIT, BUILD_PROFILE,
# BUILD_JOBS (optional), and the values of linux-toolchain.json: PIN_IMAGE,
# PIN_DEBIAN_SNAPSHOT, PIN_APPIMAGETOOL_VERSION, PIN_APPIMAGETOOL_SHA256,
# PIN_APPIMAGE_RUNTIME_VERSION, PIN_APPIMAGE_RUNTIME_SHA256.

set -euo pipefail

readonly target=x86_64-unknown-linux-gnu
readonly package=sam-desktop-companion
readonly source_folder=/work/source
readonly cargo_home=/work/cargo-home
readonly target_folder=/work/target
readonly output_folder=/work/output
readonly appimagetool=/opt/appimagetool/appimagetool-x86_64.AppImage
readonly appimage_runtime=/opt/appimage-runtime/runtime-x86_64
readonly appimage_name="$package-x86_64.AppImage"
readonly documentation="See docs/reproducible-builds.md."

fail() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

# Sets json_value to the value as a JSON string. The values are versions,
# names and hashes, thus a control character is an error.
to_json_string() {
    local value="$1"
    [[ ! $value =~ [[:cntrl:]] ]] || fail "The value '$value' contains a control character."
    value="${value//\\/\\\\}"
    json_value="\"${value//\"/\\\"}\""
}

sha256_of_file() {
    local hash
    hash="$(sha256sum -- "$1")"
    printf '%s' "${hash%% *}"
}

verify_sha256() {
    local file="$1" expected="$2"
    [[ $expected =~ ^[0-9a-f]{64}$ ]] || fail "The SHA-256 of $file in linux-toolchain.json is not valid."
    [[ "$(sha256_of_file "$file")" == "$expected" ]] ||
        fail "$file does not have the SHA-256 of linux-toolchain.json. Build the image again. $documentation"
}

mode="${1-}"
[[ $mode == fetch || $mode == build ]] || fail "Usage: build-in-container.sh fetch|build"
cd "$source_folder"

# Cargo reads the configuration files of all parent folders of the source and
# of CARGO_HOME. The configuration of the repository is a part of the source.
for configuration_folder in "$cargo_home" /work/.cargo /.cargo; do
    for name in config.toml config; do
        if [[ -e $configuration_folder/$name ]]; then
            fail "The Cargo configuration file $configuration_folder/$name of the container can change the program file. ($cargo_home is target/linux-build/cargo-home of the repository.)"
        fi
    done
done

# Rust: the toolchain of rust-toolchain.toml directly, without rustup. Thus
# rustup does not install the components of the file.
rust_version="$(sed -n 's/^channel[[:space:]]*=[[:space:]]*"\([^"]*\)"[[:space:]]*$/\1/p' rust-toolchain.toml)"
[[ -n $rust_version ]] || fail "rust-toolchain.toml has no channel."
toolchain_folder="${RUSTUP_HOME:-/usr/local/rustup}/toolchains/$rust_version-$target"
[[ -x $toolchain_folder/bin/cargo ]] ||
    fail "The image has no Rust $rust_version. Change the image in linux-toolchain.json. $documentation"
export PATH="$toolchain_folder/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
export CARGO_HOME="$cargo_home"
unset RUSTUP_HOME RUSTUP_TOOLCHAIN

# More attempts than the default of Cargo for a network error. The fetch
# step does not change the program file.
if [[ $mode == fetch ]]; then
    CARGO_NET_RETRY=10 cargo fetch --locked --target "$target"
    exit 0
fi

# The inputs

default_base_url="${SAM_DEFAULT_BASE_URL-}"
[[ -n $default_base_url ]] || fail "SAM_DEFAULT_BASE_URL is not set."
[[ ${SOURCE_DATE_EPOCH-} =~ ^[0-9]+$ ]] || fail "SOURCE_DATE_EPOCH is not a number."
[[ ${BUILD_COMMIT-} =~ ^[0-9a-f]{40,64}$ ]] || fail "BUILD_COMMIT is not a commit."
profile="${BUILD_PROFILE-}"
case "$profile" in
    "" | dev | test | bench) fail "'$profile' is not a release profile." ;;
esac
jobs="${BUILD_JOBS-}"
[[ -z $jobs || $jobs =~ ^[1-9][0-9]*$ ]] || fail "BUILD_JOBS is not a number."
export SOURCE_DATE_EPOCH

verify_sha256 "$appimagetool" "${PIN_APPIMAGETOOL_SHA256-}"
verify_sha256 "$appimage_runtime" "${PIN_APPIMAGE_RUNTIME_SHA256-}"

rustc_version="$(rustc --version)"
[[ $rustc_version == "rustc $rust_version "* ]] ||
    fail "rustc is '$rustc_version', but rust-toolchain.toml requires $rust_version."
cargo_version="$(cargo --version)"
c_compiler_version="$(cc --version | head -n 1)"

# The program

# The paths of the source and of the Cargo folder are in the program, for
# example in the locations of a panic. The build id of the linker is a hash of
# the content. The arguments are separated by 0x1F.
rust_flags=(
    "--remap-path-prefix=$source_folder=/build"
    "--remap-path-prefix=$cargo_home=/cargo"
    "-Clink-arg=-Wl,--build-id=sha1"
)
CARGO_ENCODED_RUSTFLAGS="$(IFS=$'\x1f' && printf '%s' "${rust_flags[*]}")"
export CARGO_ENCODED_RUSTFLAGS

cargo_arguments=(build --frozen --profile "$profile" --package "$package" --target "$target" --target-dir "$target_folder")
if [[ -n $jobs ]]; then
    cargo_arguments+=(--jobs "$jobs")
fi
cargo "${cargo_arguments[@]}"

program="$target_folder/$target/$profile/$package"
[[ -f $program ]] || fail "Cargo did not write $program."
echo "The libraries of the program:"
objdump --private-headers "$program" | awk '$1 == "NEEDED" { print "  " $2 }'
# The newest version of glibc in the symbols of the program, thus the oldest
# glibc that can start it
minimum_glibc="$(objdump --dynamic-syms "$program" | { grep --only-matching 'GLIBC_[0-9][0-9.]*' || true; } | sed 's/^GLIBC_//' | sort --unique --version-sort | tail -n 1)"
[[ -n $minimum_glibc ]] || fail "The program has no symbols of glibc."

# The AppImage: the program, the desktop file and the icon. Each file gets a
# fixed mode and the time of the commit. mksquashfs sorts the files, gives
# them the owner root, and gets no extended attributes.

app_directory="$(mktemp --directory)/AppDir"
umask 022
mkdir --parents "$app_directory/usr/bin"
install --mode=0755 "$program" "$app_directory/usr/bin/$package"
install --mode=0644 "crates/app/assets/linux/$package.desktop" "$app_directory/$package.desktop"
install --mode=0644 crates/app/assets/windows/notification-icon.png "$app_directory/$package.png"
ln --symbolic "usr/bin/$package" "$app_directory/AppRun"
ln --symbolic "$package.png" "$app_directory/.DirIcon"
find "$app_directory" -exec touch --no-dereference --date="@$SOURCE_DATE_EPOCH" {} +

# appimagetool runs in an empty folder, thus it finds no .appimageignore. It
# adds no update information and no signature without the arguments
# --updateinformation, --guess and --sign. VERSION would change the desktop
# file. mksquashfs uses SOURCE_DATE_EPOCH as the time of the file system, and
# one processor, thus the number of processors does not change the order of
# the data.
appimagetool_folder="$(mktemp --directory)"
(
    cd "$appimagetool_folder"
    env --unset=VERSION ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 \
        "$appimagetool" --no-appstream \
        --runtime-file "$appimage_runtime" \
        --mksquashfs-opt -no-xattrs \
        --mksquashfs-opt -processors --mksquashfs-opt 1 \
        "$app_directory" "$output_folder/$appimage_name"
)

# The results

appimage_hash="$(sha256_of_file "$output_folder/$appimage_name")"
program_hash="$(sha256_of_file "$program")"
install --mode=0755 "$program" "$output_folder/$package"
default_base_url_hash="$(printf '%s' "$default_base_url" | sha256sum)"

manifest_fields=(
    program "$appimage_name"
    sha256 "$appimage_hash"
    program_file "usr/bin/$package"
    program_file_sha256 "$program_hash"
    commit "$BUILD_COMMIT"
    target "$target"
    profile "$profile"
    rustc "$rustc_version"
    cargo "$cargo_version"
    c_compiler "$c_compiler_version"
    minimum_glibc "$minimum_glibc"
    image "${PIN_IMAGE-}"
    debian_snapshot "${PIN_DEBIAN_SNAPSHOT-}"
    appimagetool "${PIN_APPIMAGETOOL_VERSION-}"
    appimagetool_sha256 "${PIN_APPIMAGETOOL_SHA256-}"
    appimage_runtime "${PIN_APPIMAGE_RUNTIME_VERSION-}"
    appimage_runtime_sha256 "${PIN_APPIMAGE_RUNTIME_SHA256-}"
    sam_default_base_url_sha256 "${default_base_url_hash%% *}"
)
{
    printf '{\n'
    for ((index = 0; index < ${#manifest_fields[@]}; index += 2)); do
        separator=","
        if ((index + 2 == ${#manifest_fields[@]})); then
            separator=""
        fi
        to_json_string "${manifest_fields[index]}"
        key="$json_value"
        to_json_string "${manifest_fields[index + 1]}"
        printf '  %s: %s%s\n' "$key" "$json_value" "$separator"
    done
    printf '}\n'
} >"$output_folder/$package-linux-build.json"

printf 'Program:  %s\n' "$program_hash"
printf 'AppImage: %s\n' "$appimage_hash"
printf 'glibc:    %s or newer\n' "$minimum_glibc"
