# Releasing

The workflow [Release](../.github/workflows/release.yml) builds, compares and signs a release of the program, and makes a draft release on GitHub. The owner writes the notes and publishes the draft. Then the programs find the new release (see [Updates](./updates.md)).

## Files of a release

| File | Content |
| - | - |
| `sam-desktop-companion.exe` | The Windows program |
| `sam-desktop-companion-x86_64.AppImage` | The Linux program (experimental) |
| `sam-desktop-companion-windows-build.json`, `sam-desktop-companion-linux-build.json` | The build manifests (see [Reproducible builds](./reproducible-builds.md)) |
| `release-manifest.json` | The version and the SHA-256 of the programs (see [Updates](./updates.md#release-files)) |
| `release-manifest.json.minisig` | The minisign signature of the release manifest |
| `SHA256SUMS` | The SHA-256 of the programs, in the format of `sha256sum` |
| `THIRD-PARTY-LICENSES.html` | The notices of the third-party licenses |

The names do not change from release to release, because the programs get the files of the newest release by their names (see [Release files](./updates.md#release-files)).

## Settings of the repository

Do these steps one time, before the first release:

1. Add the repository secrets `SAM_DEFAULT_BASE_URL`, `SAM_DEFAULT_AUTH_URL` and `SAM_DEFAULT_API_URL`: the addresses of SAM, of its authentication service and of its API service.
2. Make the environment `release`: the owner as the required reviewer, and only the branch `main` as the deployment branch. Add the secret `MINISIGN_SECRET_KEY` to the environment: the full content of the secret key file of minisign. Make the key without a password (`minisign -G -W`), because the workflow cannot type a password. Keep a copy of the secret key outside of GitHub.
3. Turn on the immutable releases of GitHub. Then nobody can change the files or the tag of a published release.
4. Add a ruleset for the tags `v*`: restrict the creation, the update and the deletion, with the role "Repository admin" in the bypass list. Then only the owner can make a tag `v*`, also when the owner publishes a draft.

## Make a release

1. Change `version` in `[workspace.package]` of `Cargo.toml`, and run `cargo update --workspace` to change the versions of the crates of the workspace in `Cargo.lock`. Merge this change into `main` with a pull request. Each version must be higher than the version of the newest release.
2. Start the workflow Release on `main`: in the tab "Actions" of GitHub, or with `gh workflow run release.yml --ref main`.
3. The job "Check the version" stops when the tag, a release or a draft of the version exists, or when the version is not higher than the version in the release manifest of the newest release.
4. The workflow builds the Windows program and the AppImage twice, and compares the files. It stops when the two files are different (see [Reproducible builds](./reproducible-builds.md)).
5. GitHub asks the owner to approve the job "Sign". Approve it only for a run that you started. The job writes the release manifest, signs it with the key of the environment, and verifies the signature with the keys of `release-keys/`.
6. The job "Make the draft release" makes the draft `v<version>` with all files of the release. The summary of the run has the link.
7. Write the notes of the draft in English. The template is [`.github/release-notes-template.md`](../.github/release-notes-template.md):
   - Write the parts "New", "Improved" and "Fixed" for the users: short, plain, and without technical details. The UI is German, thus use the German labels of the UI, for example the tab "Einstellungen". Remove each empty part.
   - "New fields of the game logs": name each new field of the capability `log_entries`. A new field leaves the computer without a new question, thus the users learn it from these notes (decision 43 of the [Remote Control Program](https://github.com/simonknittel/sam/blob/main/docs/architecture/remote-control-program/README.md#decisions)). To find the new fields, compare the shared definitions with the previous release: `git diff v<previous version> -- shared/definitions/`. Remove the part when there is no new field.
8. Check the files of the draft before you publish it. Each token with write access to the repository can change the files of a draft, and the published files cannot change. In the root of the repository, on the commit of the build:

   ```bash
   repository="$PWD"
   cd "$(mktemp -d)"
   gh release download v<version> --repo simonknittel/sam-desktop-companion
   minisign -V -p "$repository/release-keys/<key id>.pub" -m release-manifest.json
   sha256sum --check SHA256SUMS
   python3 -I -c 'import json; print(json.load(open("release-manifest.json"))["commit"])'
   ```

   The last command must give the commit of the build (`git -C "$repository" rev-parse HEAD`). The files are in a temporary folder, because the build scripts stop when the repository has files that are not in Git.
9. Publish the draft. GitHub makes the tag `v<version>` on the commit of the build, and locks the files. The form of the draft in the browser fills in the tag. A publish through the API must set the tag together with `draft=false`, else the release gets a placeholder tag (`untagged-…`), which cannot change after the publish:

   ```bash
   gh api --method PATCH repos/simonknittel/sam-desktop-companion/releases/<release id> -f tag_name=v<version> -F draft=false
   git ls-remote --tags origin refs/tags/v<version>
   ```

   `<release id>` is the `id` of the draft in `gh api repos/simonknittel/sam-desktop-companion/releases`. The tag must point at the commit of the release manifest (step 8).

## A failed or a wrong release

- A run that stops before the job "Sign" makes no release. Correct the cause, and start the workflow again.
- Never use a version again after the job "Sign" ran for it. The signature of the release manifest stays valid also when you delete the draft, and the artifacts of the run stay downloadable for 7 days. Thus delete the draft, change the version in `Cargo.toml` to a higher version, and start the workflow again. The check of the version does not find a deleted draft, thus you must do this yourself.
- GitHub never gives a draft to the programs.
- A published release cannot change. To correct it, publish a release with a higher version. The programs offer only higher versions, thus a release that a program installed stays on that computer until the next release.

## Change the release key

See [Release keys](./updates.md#release-keys).
