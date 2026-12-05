# SAM Desktop Companion

The desktop companion of SAM: a program for Windows and Linux that connects the Star Citizen game client with SAM. It is a runtime of the [Remote Control Program](https://github.com/simonknittel/sam/blob/main/docs/remote-control-program/README.md#desktop-companion). The architecture, the decisions and the protocol are in the SAM repository.

The rules for the work in this repository are in [AGENTS.md](./AGENTS.md).

## Structure

| Location | Content |
| - | - |
| `crates/core` | The library: everything that needs no window. Its tests run on Linux and on Windows. |
| `crates/app` | The program: the windows with GPUI and GPUI Kit, the tray icon and the start with the operating system. |
| `scripts/` | The Windows build from WSL2, the reproducible release build, the copy of the shared definitions, the check of the dependency age, and the recorder of the gRPC interface of the game (`record-grpc-telemetry.py`). |
| `windows-toolchain.json` | The versions of the MSVC toolset and of the Windows SDK for the release build. |

## Set up WSL2

1. Install the system packages of GPUI:

   ```bash
   sudo apt-get update && sudo apt-get install -y build-essential pkg-config libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-xcb-dev libxcb1-dev libfontconfig-dev libfreetype-dev libvulkan-dev libdbus-1-dev
   ```

2. Install `rustup`. `rust-toolchain.toml` selects the version of Rust, and `cargo` installs it at the first command.

## Set up Windows

WSL2 cannot build the Windows program, because GPUI compiles its shaders with `fxc.exe` of the Windows SDK. Install on Windows:

1. The C++ build tools of Visual Studio (the workload "Desktop development with C++"). It contains the Windows SDK with `fxc.exe`.
2. `rustup` for the target `x86_64-pc-windows-msvc`.

A release build needs the exact versions of `windows-toolchain.json`: see [Reproducible builds](./docs/reproducible-builds.md).

The local stack of SAM runs in WSL2. The Windows program reaches it on `localhost` only with the mirrored network mode of WSL2 (`networkingMode=mirrored` in `.wslconfig`).

## SAM address and settings

| Environment variable | Read at | Content |
| - | - | - |
| `SAM_DEFAULT_BASE_URL` | The build | The SAM address of the program. The build sets it. The value is not in the repository. |
| `SAM_BASE_URL` | The start | Replaces the SAM address, for example `http://localhost:3000` for the local stack. |

Without both variables, the program does not start. The address is an origin with `https` (for example `https://sam.example.com`), or with `http` for a loopback host.

Each SAM address has its own settings folder and its own entry in the credential store of the operating system, thus the local stack and production never share data. The settings folder is `sam-desktop-companion/<scheme>_<host>_<port>` in `%LOCALAPPDATA%` on Windows and in `~/.config` on Linux. It contains the settings, the files of the local access layer, the lock of the single copy, the icon of the notifications (Windows) and the diagnostics log of the last 7 days.

## Command line of the program

| Argument | Content |
| - | - |
| `--autostart` | The start with the operating system: after the onboarding and while the option "Beim Schließen im Infobereich weiterlaufen" is on, the program opens no window and stays in the tray. Else the window opens. A Linux desktop without a tray (a host of the StatusNotifierItem protocol) shows the window after 5 seconds. |
| `--sam-base-url <address>` | Replaces `SAM_BASE_URL`. The entries of the autostart and of the URL scheme have it for an address that is not the address of the build, because the registry of Windows cannot set an environment variable. |
| `<URL>` | The URL of a link, as the last argument. The settings URL (the open URL of the shared definitions, `desktop_companion_open_url` in `catalog.json`, with the path `/settings`, also with a trailing slash) shows the window with the tab "Einstellungen". Each other URL acts like a start without a URL. The program ignores each argument after the URL, and writes no URL into the log. |

## URL scheme and second start

Each website can open a link of the scheme, thus a URL only shows the window. It never starts, stops, changes or logs in anything.

- At each start, the program registers the scheme of the shared definitions (`desktop_companion_url_scheme`) for the user, without the rights of an administrator. One scheme has one program: the last start wins, also for a different SAM address.
  - Windows: the key `HKCU\Software\Classes\<scheme>` with `URL Protocol`, `DefaultIcon` and `shell\open\command` (the program file, `--sam-base-url` for an address that is not the address of the build, and `"%1"`).
  - Linux: the file `sam-desktop-companion.desktop` in `~/.local/share/applications` with `MimeType=x-scheme-handler/<scheme>`, and the default handler of `x-scheme-handler/<scheme>` in `~/.config/mimeapps.list`.
- A second start for the same settings folder (with or without a URL) asks the running copy to show its window, and ends. When the running copy does not confirm, the second start shows a message. A second start with `--autostart` and without the settings URL ends without a message.
- The endpoint of this hand-over is local, and only the user reaches it. Its name has a hash of the path of the settings folder. On Linux, it is a socket in the folder `sam-desktop-companion` of `$XDG_RUNTIME_DIR` (without that variable: the folder `handover` of the settings folder), with the folder mode 0700 and the socket mode 0600. On Windows, it is a named pipe that refuses remote clients. The running copy accepts only two fixed requests (show the window, and show the window with the tab "Einstellungen") of a maximum of 64 bytes.

## Run in the background

- After the sign-in, the runtime always runs, until a sign-out or the quit of the program. The log file connector needs the Star Citizen folder. Without it, the runtime connects to SAM and runs the gRPC connector with the port 2942, and the frame batches have no environment, no build and no game version. After the setup (the sign-in and the Star Citizen folder), the header of the section "Konto" in the tab "Einstellungen" and the tooltip of the tray icon show the state of the connection to SAM.
- The runtime uploads automatically only the entries from the start of its reading (also after a different Star Citizen folder) and from the end of a switch, of the types that are on. The entries that wait for a reconnect stay only in memory, up to 50,000 entries, and go up after the reconnect. A connection that ends without a reconnect (for example after a refused token) removes them, and a quit or a crash loses them: nothing of the live upload is on the disk. Older entries go up only with the request under "Ältere Game Logs hochladen". The days of its date range are days in Europe/Berlin, like in the Log Analyzer of SAM. A log file that cannot be read does not stop the count: the diagnostics log gets the number of these files.
- While the option "Beim Schließen im Infobereich weiterlaufen" in the tab "Einstellungen" is on (off by default) and the onboarding is done, closing the window keeps the program in the tray. Else, closing the window quits the program. The menu of the tray icon opens the window and quits the program. A click on the icon opens the window.
- Without a tray (on Linux: no session bus, or no host of the StatusNotifierItem protocol, for example GNOME without an extension), closing the window quits the program.
- The first run in the background (the window closes, or a start with the operating system, each while the option is on and the onboarding is done) shows a notification of the operating system, only once: the settings keep its time. A failed notification writes a warning into the diagnostics log, and the next run in the background tries again. On Windows, a click opens the settings URL of the URL scheme.
- When the sign-in ends while the window is closed, for example after a sign-out in SAM, a notification tells it, once for each ended sign-in. On Windows, a click opens the open URL of the URL scheme, thus the window with the sign-in.
- The notifications:
  - Windows: a toast. A program without a package needs an AppUserModelID, thus the program writes the key `HKCU\Software\Classes\AppUserModelId\SAM.DesktopCompanion` (with `.<folder name of the settings folder>` for an address that is not the address of the build) with `DisplayName` and `IconUri`. The icon is the file `notification-icon.png` in the settings folder.
  - Linux: `Notify` of `org.freedesktop.Notifications` on the session bus. A click does nothing.
- The option "Mit dem System starten" in the tab "Einstellungen" writes a value in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` on Windows, and the file `sam-desktop-companion.desktop` in `~/.config/autostart` on Linux. A SAM address that is not the address of the build has its own entry. The program writes the entry again at each start while the option is on, because a portable program can move.

## gRPC connector

The sub-tab "Telemetry (gRPC)" of the tab "Connectors" shows the connector. It is the first sub-tab, and the window shows it first. It reads `TelemetryStream` of the gRPC interface of the game on `127.0.0.1` (see [The gRPC interface of the game client](https://github.com/simonknittel/sam/blob/main/docs/remote-control-program/grpc-interface.md)), and uploads the messages without a change as frames. SAM decodes the frames and derives the states (see [The gRPC connector](https://github.com/simonknittel/sam/blob/main/docs/remote-control-program/README.md#the-grpc-connector) and [Field mappings of the gRPC frames](https://github.com/simonknittel/sam/blob/main/docs/remote-control-program/README.md#field-mappings-of-the-grpc-frames) of the concept). The program has no definitions of the messages.

- Before each try, the connector takes the environment folder of the Star Citizen folder whose `Game.log` changed last (only the time of the file, never its content). The port comes from `USER.cfg` of this folder (`grpc.client.server.port`), else 2942. The frame batches of the connection get the name of the folder as the environment (for example `LIVE`), and `RequestedP4ChangeNum` and `Version` of `build_manifest.id` of the folder as the build and the game version. The checks of `shared/definitions/log-file-header.json` apply to the three values, and a value that is not valid is null. Thus the owner can play LIVE and the PTU with the same port.
- The connector runs while the runtime runs. It reads only the framing of gRPC (5 bytes before each message), and is connected to the game from the first valid message. A stream without data for 5 seconds ends. The program does not detect the process of the game. Thus the connector tries 1 second after the start of the runtime, and then in a cycle: after 1 minute, after 2 more minutes, then every 3 minutes. The end of a connection starts the cycle again. A compressed message or a message above 1 MiB stops the connector until the next start of the program, and the sub-tab shows a note.
- The part "Einstellungen" of the sub-tab shows "Verbunden" in its header while the connector is connected to the game. It has one row for each environment folder with one state:
  - "Verbunden": the connector is connected to the game of this folder, and `USER.cfg` turns the gRPC server and the telemetry on (or the program cannot read the file).
  - "Nicht verbunden": `USER.cfg` turns the gRPC server and the telemetry on, and the connector is not connected to the game of this folder. A missing or a not valid port does not change the state: then the game and the connector take the port 2942.
  - "Deaktiviert": else, also while the game still sends after "Telemetrie deaktivieren", until its next start.
- The program reads `USER.cfg` at the start of the runtime, after a change of the Star Citizen folder, after a write, and when the sub-tab shows (a click on the sub-tab, or on the tab "Connectors" while the sub-tab is selected). A line `key=value` can have spaces around `=`, the letter case of a key has no effect, a line that starts with `;`, `--`, `//` or `#` is a comment, one of these markers after a space starts a comment at the end of a line, the last line of a key wins, and `true` and `1` turn a switch on.
- The program does not change a `USER.cfg` in UTF-16 (a byte order mark of UTF-16, or a NUL byte), or with a key of the gRPC server in a line without `=` (for example `grpc.client.server.port 2943`, in the style of the console of the game). A change of such a file shows an error in the dialog.
- A row with "Deaktiviert" has the button "Telemetrie aktivieren", the other rows have "Telemetrie deaktivieren". The button opens a modal dialog, and the program changes `USER.cfg` only after the confirmation. An error shows in the dialog. A success closes the dialog, and the row shows the new state. The game reads the lines at its next start.
- Each change copies an existing `USER.cfg` to `USER.cfg.<date>_<time>.bak` next to it, and writes the file atomically. All other bytes stay: the other lines, the line ends, the comments at the end of a line, a byte order mark and a valid port of the owner. A failed write keeps the backup copy and the previous file.
  - "Telemetrie aktivieren" changes the value of the last line of each key that is off to `true`, and a port that is not valid to `2942`. It adds each missing line at the end, and makes the file when it does not exist.
  - "Telemetrie deaktivieren" changes the value of the last line of `grpc.client.server.enabled` and of `server.game.telemetry.enabled` to `false` when it is on. It adds no line, because a missing switch is off in the game.
- The part "Daten hochladen" of the sub-tab has the switch "Live-Daten hochladen". It is off by default. Its value is in the file of the local access layer (`grpc_upload_turned_on_at`, the time when the owner turned it on). A file without this field keeps the rules of the log entry types, and the switch is off. While the switch is off, or a switch of the organization stops the uploads, no frame leaves the computer. While it is on, all data of the interface goes up, also the fields whose meaning is not known.
- The runtime announces the connector only while it is connected to the game, without capabilities (see [Announcement](https://github.com/simonknittel/sam/blob/main/docs/remote-control-program/README.md#announcement) of the concept). The local access layer has one rule for each capability of the connector in the catalog, each with the value of the switch. The channel sends a maximum of one `announce` each second with a burst of 4, below the rate of the relay service.
- The channel accepts a frame only while it is connected to the relay service and the upload is permitted, and keeps the frames until their batch goes up:
  - A frame that is byte-identical to the last frame that the channel accepted does not go up (for the main menu, see [Protocol](https://github.com/simonknittel/sam/blob/main/docs/remote-control-program/README.md#protocol) of the concept). The comparison starts again after a refused batch, at the end of a connection and while the upload is not permitted. Thus after such a gap, the current frame goes up once.
  - A frame above `maximum_frame_bytes` of the catalog does not go up (see [Limits](https://github.com/simonknittel/sam/blob/main/docs/remote-control-program/README.md#limits) of the concept).
  - The channel sends a maximum of one `grpc_frames` message in `minimum_upload_interval_milliseconds` of the connector, without a burst. A batch has all waiting frames in the order of their arrival, each with the time of its arrival, and the game of the oldest frame. The waiting frames leave the channel at the end of each connection of the connector, thus all frames of a batch have the same game.
  - The channel keeps the newest `maximum_frames_per_batch` frames. Thus more frames in one interval do not go up.
  - No frame waits for a connection: the frames of a lost connection never go up. A frame older than the stale time of the states (`stale_after_milliseconds`) does not go up, also not after a refusal.
  - A batch that the relay service refused with a temporary error (`internal_error`, `token_not_valid` or `rate_limit_exceeded`) goes back in front of the waiting frames and goes up after the delay. After `capability_not_announced`, it waits for the next `announce`. The newest `maximum_frames_per_batch` frames win over a resend: a refused batch goes up again only when fewer new frames came during the pause.
  - After `message_not_valid` or `entries_not_valid`, no frame goes up until the next connection: the relay service counts each refusal as an error, and `maximum_errors_per_minute` of the relay limits would close the connection, also for the log entries.
- The diagnostics log gets the counts of the frames that do not go up, never a frame.
- `cargo test --package companion-core reads_the_frames_of_the_running_game -- --ignored` reads one frame of the running game on the port 2942, also from WSL2, and tells no value of the game.

## Assets

The program contains Roboto Mono (`crates/app/assets/fonts/`) from [googlefonts/RobotoMono](https://github.com/googlefonts/RobotoMono). Its license is the SIL Open Font License 1.1 (`crates/app/assets/fonts/OFL.txt`).

The Windows program contains the icon of SAM as the icon resource 1 (`crates/app/assets/windows/`), and a version resource with the name of the program for the Task Manager. The build script embeds them, with the version of the package. `notification-icon.png` is the image of 256 pixels of `icon.ico`, for the notifications.

## Look

The program has the colors and the controls of the sharing popover of SAM (`crates/app/src/theme.rs` and `crates/app/assets/theme.json`).

- Each window has the background of the pages of SAM (`background-primary` in `apps/app/src/styles/globals.css` of SAM): a radial gradient from dark red at the bottom center to black, and a grid of dots every 15 pixels. GPUI has only linear gradients with two stops. Thus the program creates an image of the gradient once, and draws it with the size of the circle of the window (`crates/app/src/ui/background.rs`). A canvas draws the dots.
- The surfaces have the semi-transparent colors of SAM, thus the background shows through them. The check boxes and the tooltips stay opaque.
- The page in the browser after a sign-in has the same background, with the CSS of SAM (`crates/core/src/login/loopback.rs`).

## Commands

Run the commands in the root of the repository.

- `cargo run --package sam-desktop-companion`: starts the Linux program. In WSL2, the window opens through WSLg. With the mirrored network mode, the gRPC connector reaches the game on Windows at `127.0.0.1`. The times of the files on the Windows drive are correct in WSL2, thus the program finds the environment of the running game. WSLg has no desktop portal and no credential store: the folder dialog does not open, and the program keeps the sign-in only in memory. For a test, quit the program and set `installation_folder` in `settings.json` of the settings folder (for example `/mnt/f/…/StarCitizen`) instead of the dialog.
- `scripts/run-on-windows.sh [--release]`: copies the working tree to a folder on the Windows drive, builds the Windows program there and starts it. Set `SAM_BASE_URL` to connect to a different SAM, for example `SAM_BASE_URL=http://localhost:3000` for the local stack.
- `scripts/build-release.ps1` (on Windows): the reproducible release build of the Windows program. See [Reproducible builds](./docs/reproducible-builds.md).
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`: the checks before a commit.
- `cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings`: Clippy for the Windows code in WSL2. It needs the system package `gcc-mingw-w64-x86-64` and `rustup target add x86_64-pc-windows-gnu`.
- `python3 -I scripts/check-dependency-age.py Cargo.lock [--base <old Cargo.lock>]`: lists the dependency versions that are younger than 7 days.

## Continuous integration

- The Linux job runs on each pull request: the format, Clippy (also for the Windows target `x86_64-pc-windows-gnu`), the tests and the age of the new dependency versions.
- The Windows job runs on `main` and on a manual start. It builds the Windows program with `scripts/build-release.ps1` and keeps the program, its SHA-256 and its build manifest as the artifact `sam-desktop-companion-windows` for 7 days. The summary of the job shows the SHA-256.
- The workflow `Reproducibility` runs only on a manual start. It builds the Windows program twice and stops when the two program files are different.
- Renovate runs in this repository like in SAM. It needs the secret `RENOVATE_TOKEN`.
