# Architecture

The architecture of the Remote Control Program, its decisions and its protocol are in the SAM repository: [Remote Control Program](https://github.com/simonknittel/sam/blob/main/docs/architecture/remote-control-program/README.md#desktop-companion). This document describes only the code of this repository.

## Structure

| Location | Content |
| - | - |
| `crates/core` | The library: everything that needs no window. Its tests run on Linux and on Windows. |
| `crates/app` | The program: the windows with GPUI and GPUI Kit, the tray icon and the start with the operating system. |
| `release-keys/` | The public minisign keys of the releases (see [Updates](./updates.md#release-keys)). |
| `shared/` | The copy of the shared definitions and of the shared test data of SAM ([definitions](../shared/definitions/README.md), [test data](../shared/fixtures/README.md)). `scripts/sync-shared-definitions.sh` and the workflow "Sync the shared definitions" copy them. |
| `scripts/` | The Windows build from WSL2, the reproducible release builds of Windows and Linux (with the container image and the build manifest of the Linux build in `scripts/linux-release/`), the release manifest (`write-release-manifest.py`), the copy of the shared definitions, the check of the dependency age, and the notices of the third-party licenses. `record-grpc-telemetry.py` is a research tool, and the program does not use it: it records the raw messages of the gRPC interface of the game for the field map of SAM, with the passphrase of Game Telemetry from the environment variable `SAM_GAME_TELEMETRY_PASSPHRASE` (see [The gRPC interface of the game client](https://github.com/simonknittel/sam/blob/main/docs/architecture/remote-control-program/grpc-interface.md)). |
| `windows-toolchain.json` | The versions of the MSVC toolset and of the Windows SDK for the release build. |
| `THIRD-PARTY-LICENSES.html` | The notices of the third-party licenses (see [Assets](#assets)). |
| `linux-toolchain.json` | The image of Rust, the date of the Debian packages, and the versions of appimagetool and of the AppImage runtime for the release build of Linux. |

## Look

The program has the colors and the controls of the sharing popover of SAM (`crates/app/src/theme.rs` and `crates/app/assets/theme.json`).

- Each window has the background of the pages of SAM (`background-primary` in `apps/app/src/styles/globals.css` of SAM): a radial gradient from dark red at the bottom center to black, and a grid of dots every 15 pixels. GPUI has only linear gradients with two stops. Thus the program creates an image of the gradient once, and draws it with the size of the circle of the window (`crates/app/src/ui/background.rs`). A canvas draws the dots.
- The surfaces have the semi-transparent colors of SAM, thus the background shows through them. The check boxes and the tooltips stay opaque.
- The page in the browser after a sign-in has the same background, with the CSS of SAM (`crates/core/src/login/loopback.rs`).

## Assets

The program contains Roboto Mono (`crates/app/assets/fonts/`) from [googlefonts/RobotoMono](https://github.com/googlefonts/RobotoMono). Its license is the SIL Open Font License 1.1 (`crates/app/assets/fonts/OFL.txt`).

The program contains the notices of the third-party licenses (`THIRD-PARTY-LICENSES.html`): the licenses of the dependencies, of Roboto Mono, and of the icons of GPUI Kit (Lucide and Feather). The link "Lizenzen" in the tab "Einstellungen" writes the file into the settings folder and opens it in the default browser (`crates/app/src/third_party_licenses.rs`). To make the file again, see [Third-party licenses](../CONTRIBUTING.md#third-party-licenses).

The Windows program contains the icon of SAM as the icon resource 1 (`crates/app/assets/windows/`), and a version resource with the name of the program for the Task Manager. The build script embeds them, with the version of the package. `notification-icon.png` is the image of 256 pixels of `icon.ico`. It is the icon of the notifications on Windows, and on Linux the icon of the window (X11) and of the desktop file of the URL scheme (see [URL scheme](./desktop-integration.md#url-scheme-and-second-start)).

The AppImage contains the desktop file `crates/app/assets/linux/sam-desktop-companion.desktop` and `notification-icon.png` as its icon.
