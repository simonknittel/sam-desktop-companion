#!/usr/bin/env bash
# Builds the Windows program from WSL2 and starts it on Windows.
#
# WSL2 cannot build the Windows program (see CONTRIBUTING.md). This script
# copies the working tree to a folder on the Windows drive, builds there with
# the Rust toolchain of Windows (WSL interop), and starts the program.
#
# Usage: scripts/run-on-windows.sh [--release] [-- <arguments of the program>]
#
# Environment:
# - SAM_BASE_URL, SAM_AUTH_URL, SAM_API_URL: passed to the program, for example
#   for the local stack (the mirrored network mode of WSL2 is necessary). See
#   docs/configuration.md.
# - SAM_DEFAULT_BASE_URL, SAM_DEFAULT_AUTH_URL, SAM_DEFAULT_API_URL: passed to the
#   build, the default addresses of the program. The values are not in the
#   repository.
# - SAM_DESKTOP_COMPANION_UPDATE_BASE_URL, SAM_DESKTOP_COMPANION_UPDATE_PUBLIC_KEY:
#   passed to the program, for the test of an update (see docs/updates.md)
# - WINDOWS_BUILD_FOLDER: the folder in WSL2 syntax. The default is
#   %LOCALAPPDATA%\sam-desktop-companion-build.

set -euo pipefail

profile="debug"
cargo_arguments=()
if [[ "${1:-}" == "--release" ]]; then
  profile="release"
  cargo_arguments+=(--release)
  shift
fi
if [[ "${1:-}" == "--" ]]; then
  shift
fi

for command in cargo.exe cmd.exe rsync wslpath; do
  if ! command -v "$command" >/dev/null; then
    echo "Missing command: $command. See CONTRIBUTING.md." >&2
    exit 1
  fi
done

repository_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

if [[ -z "${WINDOWS_BUILD_FOLDER:-}" ]]; then
  local_app_data="$(cmd.exe /d /c "echo %LOCALAPPDATA%" 2>/dev/null | tr -d '\r')"
  WINDOWS_BUILD_FOLDER="$(wslpath "$local_app_data")/sam-desktop-companion-build"
fi

mkdir -p "$WINDOWS_BUILD_FOLDER"

# The build folder of Windows stays, thus the next build is incremental
rsync --archive --delete --exclude /target --exclude /.git \
  "$repository_root/" "$WINDOWS_BUILD_FOLDER/source/"

# WSLENV passes the variables to the Windows programs that WSL2 starts
for variable in SAM_BASE_URL SAM_AUTH_URL SAM_API_URL \
  SAM_DEFAULT_BASE_URL SAM_DEFAULT_AUTH_URL SAM_DEFAULT_API_URL \
  SAM_DESKTOP_COMPANION_UPDATE_BASE_URL SAM_DESKTOP_COMPANION_UPDATE_PUBLIC_KEY; do
  if [[ -n "${!variable:-}" ]]; then
    export "$variable"
    export WSLENV="${WSLENV:+$WSLENV:}$variable/u"
  fi
done

cd "$WINDOWS_BUILD_FOLDER/source"
cargo.exe build "${cargo_arguments[@]}" --package sam-desktop-companion \
  --target-dir "$(wslpath -w "$WINDOWS_BUILD_FOLDER/target")"

exec "$WINDOWS_BUILD_FOLDER/target/$profile/sam-desktop-companion.exe" "$@"
