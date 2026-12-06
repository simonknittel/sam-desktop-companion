<img src="./crates/app/assets/icon.svg" alt="Logo of SAM" width="64" height="64">

# SAM Desktop Companion

A program for Windows and Linux that connects the Star Citizen game client with SAM. It reads the data of the game on your computer, and uploads only the data that you permit. SAM shows the data, for example in the Log Analyzer and in the aUEC Wallet.

## Features

- **Sign-in with SAM:** you sign in with your SAM account in your browser.
- **Game Logs:** the program reads the log files of Star Citizen and uploads the new entries of the types that you select.
- **Older Game Logs:** you can upload the entries of older log files for a date range.
- **Live data:** the program reads the live data of the gRPC interface of the game (for example the health, the ship and the aUEC balance), and uploads it only while you permit it.
- **Telemetry setup:** the program turns the gRPC interface of the game on or off in `USER.cfg`, and makes a backup copy of the file first.
- **All environments:** the program reads each environment of the Star Citizen folder (for example LIVE and PTU), and uploads the data of the environment that you play.
- **Run in the background:** the program can start with the operating system and stay in the tray when you close its window.
- **Notifications:** a notification of the operating system tells you when your sign-in ended.
- **Links from SAM:** a link in SAM opens the window of the program.
- **Updates:** the program finds a new release and installs it after your confirmation.

## Download

Download the program from the [newest release](https://github.com/simonknittel/sam-desktop-companion/releases/latest):

- Windows: `sam-desktop-companion.exe`
- Linux (experimental): `sam-desktop-companion-x86_64.AppImage` (see [Linux](#linux))

The program is portable: it needs no installation.

## Usage

1. Start `sam-desktop-companion.exe`.
2. Do the steps of the onboarding: "Anmelden" and "Star-Citizen-Ordner wählen".
3. In the tab "Connectors", select the data that the program uploads:
   - Sub-tab "Game Logs": select the types under "Typen hochladen".
   - Sub-tab "Telemetry (gRPC)": click "Telemetrie aktivieren" for the environment that you play, turn on "Live-Daten hochladen", and start Star Citizen again.
4. Optional: in the tab "Einstellungen", turn on "Mit dem System starten" and "Beim Schließen im Infobereich weiterlaufen".

## Check the download

Download the program only from the [releases](https://github.com/simonknittel/sam-desktop-companion/releases) of this repository, and check the download before the first start.

`SHA256SUMS` of the release contains the SHA-256 of each program file. Download it into the folder of the program.

- Windows (PowerShell, in the download folder):

  ```powershell
  Get-FileHash .\sam-desktop-companion.exe
  ```

  Compare `Hash` with the value in front of `sam-desktop-companion.exe` in `SHA256SUMS`. The letter case is not important.

- Linux (in the download folder):

  ```bash
  sha256sum --check --ignore-missing SHA256SUMS
  ```

When the values are different, do not start the program. Download it again from the release. When the values are still different, report it (see [Security policy](./SECURITY.md)).

The SHA-256 shows that your file is the same as the file of the release. You can also build the program from the code of this repository and compare it with the file of the release: see [Reproducible builds](./docs/reproducible-builds.md).

## Updates

The program looks for a new release at each start, every 6 hours while it runs, and when SAM tells that the version of the program is too old. The button "Nach Updates suchen" in the tab "Einstellungen" looks immediately.

When a new release is available, the program shows a note. It installs the update only after you click "Jetzt aktualisieren". Then it starts again with the new version.

Before the installation, the program does these checks:

- The release manifest (`release-manifest.json`) must have a valid minisign signature (`release-manifest.json.minisig`). The program contains the public keys of the releases.
- The downloaded file must have the size and the SHA-256 of the release manifest.
- The version must be higher than the version of the program.

When the program cannot replace its own file, it shows a link to the download page.

## Linux

The Linux program is experimental: nobody in the project tests it on a Linux desktop. Only the AppImage is published, and SAM offers only the Windows program.

1. Download `sam-desktop-companion-x86_64.AppImage` from the [newest release](https://github.com/simonknittel/sam-desktop-companion/releases/latest).
2. Make the file executable: `chmod +x sam-desktop-companion-x86_64.AppImage`.
3. Start the file.

The AppImage `sam-desktop-companion-x86_64.AppImage` needs glibc 2.35 or newer (for example Ubuntu 22.04 or Debian 12) and these system packages (the names of Debian and Ubuntu):

- `libxcb1`, `libxkbcommon0` and `libxkbcommon-x11-0`
- `libwayland-client0` and `libwayland-egl1` for a Wayland desktop
- `libvulkan1` with a Vulkan driver (for example `mesa-vulkan-drivers`), or `libegl1` with an OpenGL ES driver
- `fuse3` to start the AppImage. Without FUSE, start it with `--appimage-extract-and-run`.
- Optional: a Secret Service (for example GNOME Keyring or KWallet) keeps the sign-in after the program stops. A host of the StatusNotifierItem protocol shows the tray icon.

## Report a problem

- A problem of the program: [open an issue](https://github.com/simonknittel/sam-desktop-companion/issues/new/choose) in this repository. The form is in German.
- An idea for the Remote Control Program, or a problem of SAM itself: open an issue in the [SAM repository](https://github.com/simonknittel/sam/issues).
- A security problem: never in a public issue. See [Security policy](./SECURITY.md).

## Documentation

- [Remote Control Program](https://github.com/simonknittel/sam/blob/main/docs/remote-control-program/README.md#desktop-companion) (SAM repository): the architecture, the decisions and the protocol.
- [Architecture](./docs/architecture.md): the structure of the repository, the look and the assets.
- [Configuration](./docs/configuration.md): the SAM address, the settings folder and the command line.
- [Connectors](./docs/connectors.md): the runtime, the log file connector and the gRPC connector.
- [Desktop integration](./docs/desktop-integration.md): the URL scheme, the tray, the notifications and the start with the operating system.
- [Updates](./docs/updates.md): the check for new releases, the signature of the release manifest, the installation and the change of a release key.
- [Reproducible builds](./docs/reproducible-builds.md): the release builds of the Windows program and of the AppImage.
- [Releasing](./docs/releasing.md): the release workflow, the signature and the notes of a release.
- [Contributing](./CONTRIBUTING.md): the setup of WSL2 and Windows, the commands and the continuous integration.
