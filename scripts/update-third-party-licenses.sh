#!/usr/bin/env bash
# Makes the notices of the third-party licenses (THIRD-PARTY-LICENSES.html)
# again with cargo-about: the licenses of the dependencies of the program
# (about.toml, about.hbs and Cargo.lock) and the license of the font Roboto
# Mono (crates/app/assets/fonts/OFL.txt). The program contains the file, and
# each release has it. Run the script after each change of Cargo.lock.
#
# Usage: scripts/update-third-party-licenses.sh [--check]
#
# --check: does not change the file. Stops with an error when the file is not
# current (the continuous integration).
#
# The script needs cargo-about with the version of CARGO_ABOUT_VERSION.
# Install it with:
#   cargo install cargo-about --locked --features cli --version <version>
# The continuous integration installs the same version.

set -euo pipefail

CARGO_ABOUT_VERSION="0.9.3"
FILE_NAME="THIRD-PARTY-LICENSES.html"
FONT_LICENSE="crates/app/assets/fonts/OFL.txt"
# A line of about.hbs. The script puts the text of FONT_LICENSE in its place.
FONT_LICENSE_MARKER="ROBOTO_MONO_LICENSE"

is_check=false
if [[ $# -eq 1 && "$1" == "--check" ]]; then
  is_check=true
elif [[ $# -ne 0 ]]; then
  echo "Usage: scripts/update-third-party-licenses.sh [--check]" >&2
  exit 1
fi

# The same bytes on each computer
export LC_ALL=C

repository_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repository_root"

installed_version="$(cargo about --version 2>/dev/null || true)"
if [[ "$installed_version" != "cargo-about $CARGO_ABOUT_VERSION" ]]; then
  echo "The script needs cargo-about $CARGO_ABOUT_VERSION. Install it with:" >&2
  echo "  cargo install cargo-about --locked --features cli --version $CARGO_ABOUT_VERSION" >&2
  exit 1
fi

temporary_folder="$(mktemp -d)"
trap 'rm -rf "$temporary_folder"' EXIT

# cargo-about reads the license files of all packages of Cargo.lock. After
# the download, --frozen makes sure that it uses no network and no other
# versions.
cargo fetch --locked --quiet

# Only the package of the program: the dependencies of the other packages of
# the workspace that the program does not contain are not in the file
if ! cargo about generate --frozen --fail \
  --manifest-path crates/app/Cargo.toml \
  --output-file "$temporary_folder/licenses.html" \
  about.hbs 2>"$temporary_folder/messages.txt"; then
  cat "$temporary_folder/messages.txt" >&2
  exit 1
fi

# A warning tells about a license that the file possibly does not contain,
# for example a clarification of about.toml with a wrong SHA-256
if [[ -s "$temporary_folder/messages.txt" ]]; then
  cat "$temporary_folder/messages.txt" >&2
  echo "cargo-about wrote warnings. Correct about.toml or about.hbs." >&2
  exit 1
fi

marker_count="$(grep -cx -- "$FONT_LICENSE_MARKER" "$temporary_folder/licenses.html" || true)"
if [[ "$marker_count" != "1" ]]; then
  echo "about.hbs must contain the line $FONT_LICENSE_MARKER one time." >&2
  exit 1
fi

sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g' "$FONT_LICENSE" \
  >"$temporary_folder/font-license.html"
# Some license files have the line ends of Windows. Git stores the file with
# the line ends of Linux (.gitattributes), thus the script removes each CR.
sed -e "/^$FONT_LICENSE_MARKER\$/{r $temporary_folder/font-license.html" -e 'd' -e '}' \
  "$temporary_folder/licenses.html" | tr -d '\r' >"$temporary_folder/$FILE_NAME"

# The file must not depend on the computer. The paths of the repository and
# of the Cargo folder contain the name of the user.
cargo_home="${CARGO_HOME:-$HOME/.cargo}"
for path in "$repository_root" "$cargo_home"; do
  if grep -qF -- "$path" "$temporary_folder/$FILE_NAME"; then
    echo "$FILE_NAME contains a path of this computer. Correct about.hbs." >&2
    exit 1
  fi
done

if [[ "$is_check" == true ]]; then
  if ! cmp -s "$temporary_folder/$FILE_NAME" "$FILE_NAME"; then
    diff -u "$FILE_NAME" "$temporary_folder/$FILE_NAME" | head -n 60 >&2 || true
    echo "$FILE_NAME is not current. Run scripts/update-third-party-licenses.sh, and commit the file." >&2
    exit 1
  fi
  echo "$FILE_NAME is current."
else
  cp "$temporary_folder/$FILE_NAME" "$FILE_NAME"
  echo "Wrote $FILE_NAME."
fi
