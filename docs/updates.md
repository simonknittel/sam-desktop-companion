# Updates

The program looks for new releases, shows the offer, and installs an update only after a click. The code is in `crates/core/src/update/` (the check, the download and the replacement), in `crates/app/src/updater.rs` (the schedule, the offer and the restart) and in `crates/app/src/command_line.rs` (the program file that an update replaces, and the command line of the new version).

## Release files

The workflow Release makes the releases (see [Releasing](./releasing.md)). The program gets the files of the newest published release from `https://github.com/simonknittel/sam-desktop-companion/releases/latest/download/<file name>`. This address is not the GitHub API, thus it has no rate limit. GitHub never gives a draft or a pre-release at this address. The program uses these files of a release ([all files of a release](./releasing.md#files-of-a-release)):

| File | Content |
| - | - |
| `release-manifest.json` | The version and the program files of the release (see below). |
| `release-manifest.json.minisig` | The minisign signature of the bytes of `release-manifest.json`. |
| `sam-desktop-companion.exe` | The program for `windows-x86_64`. |
| `sam-desktop-companion-x86_64.AppImage` | The program for `linux-x86_64`. |

The release manifest (schema 1):

```json
{
  "schema": 1,
  "version": "0.2.0",
  "commit": "<SHA of the commit>",
  "notes_url": "https://github.com/simonknittel/sam-desktop-companion/releases/tag/v0.2.0",
  "files": [
    { "platform": "windows-x86_64", "name": "sam-desktop-companion.exe", "size": 0, "sha256": "<hex>" },
    { "platform": "linux-x86_64", "name": "sam-desktop-companion-x86_64.AppImage", "size": 0, "sha256": "<hex>" }
  ]
}
```

The program refuses the manifest when one of these conditions is true:

- No trusted key verifies the signature. The program verifies the signature before it reads the JSON. It accepts only the prehashed signatures of minisign (the default of `minisign -S`), not the legacy signatures.
- `schema` is not 1.
- `notes_url` does not use `https`.
- `files` has no entry, or more than one entry, for the platform of the program.
- The entry of the platform has a different `name` than the file name of the table above, a `size` of 0 or above 512 MiB, or a `sha256` that is not 64 hexadecimal digits in lowercase letters.

When `version` is not higher than the version of the program, the program shows no offer. Thus nobody can give an older signed release as an update. The program compares each of the three numbers, and it refuses a version with a pre-release or build metadata.

The program ignores unknown fields. Add only fields to schema 1. A new schema stops the updates of all older programs: their users must download the new version by hand.

## Release keys

The folder `release-keys/` contains the public keys of the releases. `RELEASE_PUBLIC_KEY_FILES` in `crates/core/src/update/manifest.rs` includes them at compile time. A signature of each key in the list is valid. A test makes sure that each file is a valid public key.

To change the release key:

1. Make the new key pair with `minisign -G -W -p release.pub -s release.key`.
2. Copy `release.pub` to `release-keys/<key id>.pub` and add it as the first entry of `RELEASE_PUBLIC_KEY_FILES`. Keep the old key in the list.
3. Publish a release with the new list. Sign it with the old key.
4. Wait until most programs have this release. Then put the new secret key into the secret `MINISIGN_SECRET_KEY` of the environment `release`, and sign the next releases with it.
5. Remove the old key from the list only in a later release. A program without the new key cannot verify the new signatures: its user must download the new version by hand.

When the secret key is not secret anymore, do the same steps, but remove the old key in the release of step 3.

## Checks

The program looks for a new release:

- 10 seconds after the start, thus the check does not make the start slower
- every 30 minutes while it runs
- immediately after the relay closes the connection with the reason "update necessary"
- after a click on "Nach Updates suchen" in the tab "Einstellungen"

Only release builds look for updates. A debug build looks for updates only with `SAM_DESKTOP_COMPANION_UPDATE_BASE_URL` (see [Configuration](./configuration.md#updates-debug-builds)). A program for a different platform, or with a version that has a pre-release, does not look for updates.

Each request tries again up to 4 times in about 4 seconds after a lost connection and after a server error, because some networks reset a part of the connections. After a failed check, the next check comes after 1 minute. Each more failed check doubles this time, up to 30 minutes. A failed check shows no message. The diagnostics log tells the reason, without the address of the file. Only after a click on "Nach Updates suchen", the tab "Einstellungen" shows "Die Suche nach Updates hat nicht geklappt."

## Offer

| Place | Content |
| - | - |
| A note at the top of the window, above the onboarding and the tabs | "Version X ist verfügbar." with "Jetzt aktualisieren" and "Was ist neu?" (opens `notes_url`). A Linux program outside of an AppImage shows "Herunterladen" instead of "Jetzt aktualisieren": it opens the download page. |
| The note of the close reason "update necessary" | The buttons "Jetzt aktualisieren" (or "Herunterladen", see above) and "Was ist neu?". Then the window does not show the other note of the offer. Before a check finds the release, the note has "Zur Download-Seite". |
| The menu of the tray icon | "Auf Version X aktualisieren" opens the window and installs the update. A Linux program outside of an AppImage shows "Version X herunterladen": it opens the download page. |
| A notification of the operating system | Only when a check finds a new version while the window is not active, and only once for each version: the settings keep the version (`update_notification_version`). The notification has no answer. On Windows, a click opens the window. After "update necessary", a different notification comes instead (see [Desktop integration](./desktop-integration.md#run-in-the-background)). |
| The section "Updates" of the tab "Einstellungen" | The version of the program, the button "Nach Updates suchen" and the result of the last check. |

The download page is `https://github.com/simonknittel/sam-desktop-companion/releases/latest`.

The program finds a folder that it cannot write into only after the click on "Jetzt aktualisieren". Then the note of the error has "Zur Download-Seite" (see [Installation](#installation)).

## Installation

After a click, the program:

1. Gets the manifest again, because the release address always gives the files of the newest release.
2. Makes the new file `<program file>.update-download` in the folder of the program file. On Linux, only the user can read and write it. When a file or a symbolic link with this name exists, for example the download of a different copy of the program, the installation fails, and the program does not change that file.
3. Downloads the program file of its platform into this file. The download stops at the first byte above `size`, and after 30 minutes. Then the program compares the size with the manifest.
4. Calculates the SHA-256 of the downloaded file on disk, immediately before the replacement, and compares it with the manifest. Thus a file that changed after the download does not replace the program file.
5. Replaces its program file:
   - Windows: the program file of this start. A running program file cannot be overwritten, but it can be renamed. Thus the program renames its file to `<program file>.update-old`, and renames the download to the program file. After an error, the old file gets its name again.
   - Linux: only the AppImage of `$APPIMAGE`, and only when `$APPIMAGE` is an absolute path of a regular file (not a symbolic link) and the program file is `usr/bin/sam-desktop-companion` in the folder of `$APPDIR`. Thus a program that another AppImage starts never replaces that AppImage. Through the open file, the download gets the permissions of the AppImage. Then one rename replaces the AppImage. A Linux program outside of an AppImage does not install an update (see [Offer](#offer)).
   - An antivirus program can lock a new file for a short time. Thus each rename tries 5 times, with 500 milliseconds between the attempts.
6. Quits the runtime, ends the endpoint of the hand-over, releases the lock of the single copy, and only then starts the new program file. Else the new copy gives its start to the old copy (see [Desktop integration](./desktop-integration.md#url-scheme-and-second-start)), and ends. The new copy gets `--updated` and the addresses of the old copy (`--sam-base-url`, `--sam-auth-url`, `--sam-api-url`), but no `--autostart`. Thus it opens its window with "Aktualisiert auf Version X." until the window closes.

After an error, the old program file stays, the download is deleted, and the window shows a short note with "Zur Download-Seite". The diagnostics log tells the error, without paths.

At each start, the program deletes `<program file>.update-download`. On Windows, it also deletes `<program file>.update-old`. The old program can run for some seconds after the start of the new program. Thus the program tries again for 10 seconds.

A copy of the same program file for a different SAM address (`SAM_BASE_URL`, see [Configuration](./configuration.md#sam-address-and-settings)) thus deletes the download of a running copy at its start. Then the installation of the running copy fails safely with a read error or a different SHA-256, and its program file does not change. This case is accepted. A second start for the same SAM address does not delete the download, because it gives its start to the running copy.

## Test an update

Do the test with a local web server and a test key. Never use the release key for a test.

1. In a temporary folder, make a test key pair: `minisign -G -W -p test.pub -s test.key`.
2. Set the version in `Cargo.toml` to the next patch version. Build the program, and copy it into the folder `release` with the file name of the platform (see [Release files](#release-files)). Set the version back.
3. In the folder `release`, write `release-manifest.json` with the size (`stat -c %s <file>`) and the SHA-256 (`sha256sum <file>`) of the program file. Sign it: `minisign -S -s ../test.key -m release-manifest.json`.
4. In the folder `release`, start a web server: `python3 -m http.server 8765 --bind 127.0.0.1`.
5. Build the program with the old version. On Linux, copy the program file to `<folder>/usr/bin/sam-desktop-companion`, and to a different folder as `sam-desktop-companion-x86_64.AppImage`. Start `<folder>/usr/bin/sam-desktop-companion` with `APPDIR=<absolute path of the folder>` and `APPIMAGE=<absolute path of the copy of the AppImage>`. Set these variables for the start:

   ```sh
   SAM_BASE_URL=https://sam.example.com
   SAM_AUTH_URL=https://sam-auth.example.com
   SAM_API_URL=https://sam-api.example.com
   SAM_DESKTOP_COMPANION_UPDATE_BASE_URL=http://127.0.0.1:8765/
   SAM_DESKTOP_COMPANION_UPDATE_PUBLIC_KEY=<second line of test.pub>
   ```

   On Windows, `scripts/run-on-windows.sh` gives these variables to the program. The mirrored network mode of WSL2 is necessary for the address `127.0.0.1`.
6. After 10 seconds, the window shows the offer. Click "Jetzt aktualisieren". The new version starts and shows "Aktualisiert auf Version X." with the version of step 2.

To test an error, change the SHA-256 in the manifest and sign it again, or make the folder of the program file read-only.
