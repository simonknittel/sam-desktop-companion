#!/usr/bin/env bash
# Copies the shared definitions and the shared test data of SAM into shared/
# (see AGENTS.md and decision 32 of the Remote Control Program).
#
# Usage: scripts/sync-shared-definitions.sh <Git ref of SAM> [<SAM repository>]
#
# - The Git ref is a tag or a branch. The scheduled workflow uses the latest
#   release tag of SAM, because production runs these definitions.
# - The repository is a URL or a local path. The default is the public
#   repository on GitHub. During the development of a change on both sides, a
#   local checkout of SAM and its branch work too.

set -euo pipefail

ref="${1:?Usage: scripts/sync-shared-definitions.sh <Git ref of SAM> [<SAM repository>]}"
repository="${2:-https://github.com/simonknittel/sam.git}"

# A local clone ignores --depth and --filter without the file protocol
if [[ -d "$repository" ]]; then
  repository="file://$(cd "$repository" && pwd)"
fi

repository_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
checkout="$(mktemp -d)"
trap 'rm -rf "$checkout"' EXIT

git clone --quiet --depth 1 --branch "$ref" --filter=blob:none --no-checkout \
  "$repository" "$checkout"
git -C "$checkout" sparse-checkout set \
  remote-control-program-definitions remote-control-program-fixtures
git -C "$checkout" checkout --quiet

for folder in definitions fixtures; do
  source="$checkout/remote-control-program-$folder"
  if [[ ! -d "$source" ]]; then
    echo "SAM at $ref has no folder remote-control-program-$folder" >&2
    exit 1
  fi

  rm -rf "$repository_root/shared/$folder"
  mkdir -p "$repository_root/shared"
  cp -R "$source" "$repository_root/shared/$folder"
done

# Only the ref and the commit: a local path can contain the name of the user
commit="$(git -C "$checkout" rev-parse HEAD)"
printf '{\n  "ref": "%s",\n  "commit": "%s"\n}\n' "$ref" "$commit" \
  > "$repository_root/shared/source.json"

echo "Copied the shared definitions of SAM at $ref ($commit)."
